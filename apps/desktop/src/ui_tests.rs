use crate::{
    settings::{SettingsPage, voice_options},
    subwindows::SubWindowKey,
    view::configure_theme,
    workspace::{Connection, DEFAULT_PTT, Panel, ProfileField, Workspace, set},
};
use gpui_kit::{
    AppContext, Entity, TestAppContext, VisualTestContext, px, size, test::TestWindowExt,
};
use pigeon_audio::Audio;
use pigeon_client::{Bookmark, Identity, Profile, ProfileStore};
use pigeon_protocol::{
    Access, Channel, ChannelView, CommunityTools, DEFAULT_TEXT, DEFAULT_VOICE, Member, Role,
    Snapshot,
};
use std::{cell::RefCell, rc::Rc};

pub(crate) fn with_subwindow<R>(
    visual: &mut VisualTestContext,
    model: &Entity<Workspace>,
    key: &SubWindowKey,
    f: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App) -> R,
) -> R {
    visual.run_until_parked();
    let handle = visual.update(|_, cx| {
        model
            .read(cx)
            .subwindows
            .get(key)
            .copied()
            .unwrap_or_else(|| panic!("expected open sub-window {key:?}"))
    });
    visual
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            f(window, cx)
        })
        .unwrap()
}

pub(crate) fn client(
    cx: &mut TestAppContext,
) -> (
    Entity<Workspace>,
    &mut VisualTestContext,
    tempfile::TempDir,
    tokio::runtime::Runtime,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        configure_theme(cx);
    });
    let temp = tempfile::tempdir().unwrap();
    let store = ProfileStore::open(temp.path().to_owned()).unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let workspace = Rc::new(RefCell::new(None));
    let (_, visual) = cx.add_window_view({
        let entity = workspace.clone();
        let runtime = runtime.handle().clone();
        move |window, cx| {
            let mut profile = Profile {
                name: "Local".into(),
                address: "127.0.0.1:32579".into(),
                ..Default::default()
            };
            profile
                .pins
                .insert(profile.address.clone(), "local-test-fingerprint".into());
            let audio = Audio::start(
                Some("headless-test-disabled".into()),
                Some("headless-test-disabled".into()),
                DEFAULT_PTT,
                voice_options(&profile.preferences),
            )
            .unwrap();
            let view = cx.new(|cx| {
                let identity = Identity::generate().unwrap();
                let mut model =
                    Workspace::new(window, cx, runtime, store, profile, identity, audio);
                model.connection = Connection::Online;
                model.selected = Some(1);
                model.snapshot = Some(snapshot());
                model
            });
            *entity.borrow_mut() = Some(view.clone());
            gpui_kit::base::Root::new(view, window, cx)
        }
    });
    let model = workspace.borrow().as_ref().unwrap().clone();
    (model, visual, temp, runtime)
}

#[gpui_kit::test]
fn context_menus_act_on_the_clicked_channel_or_member(cx: &mut TestAppContext) {
    let (model, visual, _temp, _runtime) = client(cx);
    visual.update(|window, cx| {
        window.render_frame(cx);
        window.right_click(("room", 2usize), cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("popup-menu").visible());
        window.press("down", cx);
        window.press("down", cx);
        window.press("enter", cx);
        assert_eq!(model.read(cx).selected, Some(1));
    });
    with_subwindow(visual, &model, &SubWindowKey::ChannelInfo(2), |w, _| {
        assert!(w.find("channel-info").visible());
    });
    visual.update(|_, cx| {
        assert!(model.read(cx).panel == Panel::Chat);
    });

    visual.update(|window, cx| window.right_click(("room", 2usize), cx));
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        for _ in 0..3 {
            window.press("down", cx);
        }
        window.press("enter", cx);
        assert!(!model.read(cx).channel_subscribed(2));
        assert!(model.read(cx).shows_channel_members(1));
    });

    visual.update(|window, cx| window.right_click("member-local", cx));
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        window.press("down", cx);
        window.press("enter", cx);
    });
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::Profile(ProfileField::Nickname),
        |w, _| {
            assert!(w.find("save-member-profile").visible());
        },
    );

    visual.update(|window, cx| window.right_click("member-remote", cx));
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        window.press("down", cx);
        window.press("enter", cx);
        assert_eq!(model.read(cx).private_active.as_deref(), Some("remote"));
    });
}

#[gpui_kit::test]
fn sidebar_navigation_preserves_the_call_and_restores_the_conversation(cx: &mut TestAppContext) {
    let (model, visual, _temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(690.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.profile.bookmarks.push(Bookmark {
                address: "127.0.0.1:49001".into(),
                name: "Other server".into(),
                nickname: Some("Other name".into()),
                default_channel: None,
            });
            this.set_compose("channel draft", window, cx);
            this.open_direct("remote".into(), window, cx);
            this.set_compose("direct draft", window, cx);
            this.select_channel(1, window, cx);
            this.private.get_mut("remote").unwrap().unread = 2;
            cx.notify();
        });
        window.render_frame(cx);
        let home = window.find("rail-home").bounds();
        let server = window.find("rail-active-server").bounds();
        let dock = window.find("dock-settings").bounds();
        let output = window.find("output").bounds();
        let messages = window.find("message-feed").bounds();
        assert!(home.size.height >= px(42.));
        assert!(home.bottom() <= server.top());
        assert!(server.bottom() < dock.top());
        assert!(dock.right() < output.left());
        assert!(output.right() <= messages.left());
        assert!(dock.bottom() > px(630.));
        assert!(window.find("channel-members").visible());

        window.click("toggle-channel-members", cx);
        assert!(window.try_find("channel-members").is_none());
        window.click("toggle-channel-members", cx);
        assert!(window.find("channel-members").visible());
        window.click("private-nav-remote", cx);
        assert!(window.try_find("channel-members").is_none());
        assert_eq!(model.read(cx).private_active.as_deref(), Some("remote"));
        assert_eq!(model.read(cx).private.get("remote").unwrap().unread, 0);
        assert_eq!(
            model.read(cx).fields.compose.read(cx).value().as_str(),
            "direct draft"
        );

        window.click("dock-settings", cx);
        assert!(model.read(cx).panel == Panel::Settings);
        window.click(("settings-page", SettingsPage::Appearance as usize), cx);
        assert!(model.read(cx).settings_page == SettingsPage::Appearance);
        window.click("settings-back", cx);
        assert!(model.read(cx).panel == Panel::Chat);
        assert_eq!(model.read(cx).private_active.as_deref(), Some("remote"));

        window.click(("rail-bookmark", 0usize), cx);
        assert!(window.find("server-preview").visible());
        assert_eq!(model.read(cx).current_room(), Some(1));
        assert_eq!(model.read(cx).profile.address, "127.0.0.1:32579");
        assert_eq!(
            model.read(cx).fields.address.read(cx).value().as_str(),
            "127.0.0.1"
        );
        window.click("dock-settings", cx);
        window.click("settings-back", cx);
        assert!(matches!(
            &model.read(cx).panel,
            Panel::ServerPreview(addr) if addr == "127.0.0.1:49001"
        ));
        window.click("rail-active-server", cx);
        assert_eq!(model.read(cx).private_active.as_deref(), Some("remote"));
        window.click("current-voice-room", cx);
        assert!(model.read(cx).private_active.is_none());
        assert_eq!(
            model.read(cx).fields.compose.read(cx).value().as_str(),
            "channel draft"
        );
        assert_eq!(model.read(cx).current_room(), Some(1));
    });

    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.profile.preferences.sidebar_width = 420;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("toggle-channel-members").is_none());
        assert!(window.try_find("channel-members").is_none());
        let messages = window.find("message-feed").bounds();
        assert!(messages.size.width >= px(345.));
        assert!(messages.right() <= window.viewport_size().width);
        assert!(window.find("send").bounds().right() < window.viewport_size().width);
        assert!(window.find("dock-settings").visible());

        window.click("rail-add-server", cx);
        let home = window.find("connection").bounds();
        assert!(home.right() <= window.viewport_size().width);
        assert!(window.find("voice-disconnect").visible());
        model.update(cx, |this, cx| {
            this.disconnect(window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert_eq!(model.read(cx).current_room(), None);
        assert!(window.try_find("current-voice-room").is_none());
        assert!(window.find("connect").visible());
        assert!(window.find("dock-settings").visible());
    });
}

#[gpui_kit::test]
fn voice_filters_are_independent_and_persist(cx: &mut TestAppContext) {
    use pigeon_audio::NoiseSuppressionLevel;

    let (model, visual, temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(690.)));
    visual.update(|window, cx| {
        window.render_frame(cx);
        window.click("dock-settings", cx);
        window.click(("settings-page", SettingsPage::Input as usize), cx);
        let options =
            |cx: &gpui_kit::App| voice_options(&model.read(cx).profile.preferences).processing;
        assert!(!options(cx).enabled());
        window.click("echo-cancellation", cx);
        assert!(options(cx).echo_cancellation);
        assert!(!options(cx).keyboard_suppression);
        window.click("keyboard-suppression", cx);
        for (index, level) in [
            None,
            Some(NoiseSuppressionLevel::Low),
            Some(NoiseSuppressionLevel::Moderate),
            Some(NoiseSuppressionLevel::High),
            Some(NoiseSuppressionLevel::VeryHigh),
        ]
        .into_iter()
        .enumerate()
        {
            window.click(("noise-level", index), cx);
            assert_eq!(options(cx).noise, level);
            assert!(options(cx).echo_cancellation && options(cx).keyboard_suppression);
        }
        window.click(("noise-level", 0usize), cx);
        assert_eq!(options(cx).noise, None);
        window.click("echo-cancellation", cx);
        assert!(options(cx).keyboard_suppression);
        window.click(("noise-level", 2usize), cx);
    });
    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.profile.preferences.sidebar_width = 420;
            this.status.unprocessed_db = Some(-36);
            this.status.microphone_db = Some(-51);
            cx.notify();
        });
        window.render_frame(cx);
        for index in 0..=4usize {
            let choice = window.find(("noise-level", index)).bounds();
            assert!(choice.size.width > px(20.) && choice.right() <= window.viewport_size().width);
        }
        for id in ["echo-cancellation", "keyboard-suppression"] {
            let bounds = window.find(id).bounds();
            assert!(bounds.size.width > px(20.) && bounds.right() <= window.viewport_size().width);
        }
        window.click("settings-back", cx);
    });
    let saved = ProfileStore::open(temp.path().to_owned())
        .unwrap()
        .profile()
        .unwrap();
    let options = voice_options(&saved.preferences).processing;
    assert_eq!(options.noise, Some(NoiseSuppressionLevel::Moderate));
    assert!(!options.echo_cancellation && options.keyboard_suppression);
}

#[gpui_kit::test]
fn activity_controls_are_available_and_notification_settings_persist(cx: &mut TestAppContext) {
    let (model, visual, temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(690.)));
    visual.update(|window, cx| {
        window.render_frame(cx);
        window.click("dock-settings", cx);
        window.click(("settings-page", SettingsPage::Notifications as usize), cx);
        assert!(window.find("sounds-enabled").visible());
        window.click("sounds-peer-server-joined", cx);
        assert!(
            model
                .read(cx)
                .profile
                .preferences
                .notifications
                .peer_server_joined
        );
        assert!(
            !model
                .read(cx)
                .profile
                .preferences
                .notifications
                .peer_server_left
        );
        window.click("sounds-enabled", cx);
        assert!(!model.read(cx).profile.preferences.notifications.enabled);
        window.click("settings-back", cx);
        window.right_click("member-remote", cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("popup-menu").visible());
        window.press("down", cx);
        window.press("down", cx);
        window.press("enter", cx);
    });
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::Poke("remote".into()),
        |w, _| {
            assert!(w.find("send-poke").visible());
        },
    );
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.pokes.push_back(("Remote".into(), "开局了".into()));
            cx.notify();
        });
        window.render_frame(cx);
        window.click("dock-center", cx);
        window.click("dismiss-poke", cx);
        window.click("center-back", cx);
        assert!(model.read(cx).pokes.is_empty());
        model.update(cx, |this, cx| {
            this.snapshot.as_mut().unwrap().room = Some(2);
            this.select_channel(2, window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("channel-actions", cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("popup-menu").visible());
        window.press("down", cx);
        window.press("down", cx);
        window.press("down", cx);
        window.press("enter", cx);
        assert_eq!(model.read(cx).selected, Some(2));
        assert_eq!(model.read(cx).current_room(), Some(2));
    });
    with_subwindow(visual, &model, &SubWindowKey::ChannelInfo(2), |w, _| {
        assert!(w.find("channel-info").visible());
    });
    let saved = ProfileStore::open(temp.path().to_owned())
        .unwrap()
        .profile()
        .unwrap();
    assert!(!saved.preferences.notifications.enabled);
    assert!(saved.preferences.notifications.peer_server_joined);
    assert!(!saved.preferences.notifications.peer_server_left);
}

#[gpui_kit::test]
fn channel_management_and_bookmark_default_are_discoverable(cx: &mut TestAppContext) {
    let (model, visual, temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(690.)));
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("channel-permissions").visible());
        window.click("channel-permissions", cx);
    });
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, _| {
        assert!(w.try_find("save-server-password").is_none());
    });
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            let state = this.snapshot.as_mut().unwrap();
            state.members[0].role = Role::Owner;
            state.channels[0].channel.text_only = true;
            this.bookmark_default_channel(2);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("new-room").visible());
        window.click("new-channel-group", cx);
        assert!(model.read(cx).channel_form.category);
    });
    with_subwindow(visual, &model, &SubWindowKey::ChannelEditor, |w, cx| {
        assert!(w.find("save-channel").visible());
        assert!(w.try_find("voice-bitrate").is_none());
        w.click(("channel-kind", 0usize), cx);
        assert!(!model.read(cx).channel_form.category);
        w.render_frame(cx);
        w.click("voice-bitrate", cx);
    });
    with_subwindow(visual, &model, &SubWindowKey::ChannelEditor, |w, cx| {
        assert!(w.find("popup-menu").visible());
        // GPUI Kit 1.2 opens the list on the checked rate. Down advances
        // from the displayed default of 28 kbps to the next option.
        assert_eq!(
            model
                .read(cx)
                .channel_form
                .voice_kbps
                .unwrap_or(pigeon_protocol::DEFAULT_VOICE_KBPS),
            28
        );
        w.press("down", cx);
        w.press("enter", cx);
        assert_eq!(model.read(cx).channel_form.voice_kbps, Some(32));
    });
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.edit_room(Some(2), None, window, cx);
            cx.notify();
        });
    });
    with_subwindow(visual, &model, &SubWindowKey::ChannelEditor, |w, _| {
        assert!(w.find("delete-channel").visible());
    });
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, _| {
        assert!(w.try_find("save-server-password").is_some());
    });
    visual.update(|window, cx| {
        window.click("dock-settings", cx);
        window.click(("settings-page", SettingsPage::Connections as usize), cx);
        window.click(("edit-bookmark", 0usize), cx);
        assert!(window.find("bookmark-use-current").visible());
        window.click("bookmark-use-current", cx);
        window.click("save-bookmark", cx);
        assert_eq!(model.read(cx).profile.bookmarks[0].default_channel, Some(1));
    });
    let saved = ProfileStore::open(temp.path().to_owned())
        .unwrap()
        .profile()
        .unwrap();
    assert_eq!(saved.bookmarks[0].default_channel, Some(1));
}

#[gpui_kit::test]
fn nested_channels_and_quick_settings_work_at_minimum_window_size(cx: &mut TestAppContext) {
    let (model, visual, temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            let rooms = &mut this.snapshot.as_mut().unwrap().channels;
            let mut group = rooms[1].clone();
            group.channel.id = 3;
            group.channel.category = true;
            group.channel.name = "小队分组".into();
            group.can_join = false;
            rooms[0].channel.parent = Some(3);
            rooms[1].channel.parent = Some(1);
            rooms.push(group);
            cx.notify();
        });
        window.render_frame(cx);
        let group = window.find(("room", 3usize)).bounds();
        let lobby = window.find(("room", 1usize)).bounds();
        let nested = window.find(("room", 2usize)).bounds();
        assert!(group.left() < lobby.left() && lobby.left() < nested.left());
        assert!(window.find("member-local").bounds().left() > lobby.left());
        window.click(("expand-room", 3usize), cx);
        assert!(window.try_find(("room", 1usize)).is_none());
        assert_eq!(model.read(cx).current_room(), Some(1));
        window.click(("expand-room", 3usize), cx);
        assert!(window.find(("room", 2usize)).visible());

        assert!(window.try_find("quick-volume").is_none());
        assert!(window.try_find("quick-volume-toggle").is_none());
        let mic_btn = window.find("mic").bounds();
        let output_btn = window.find("output").bounds();
        let dock_settings = window.find("dock-settings").bounds();
        let voice_room = window.find("current-voice-room").bounds();
        assert!(dock_settings.right() < mic_btn.left());
        assert!(mic_btn.right() <= output_btn.left());
        assert!(voice_room.bottom() < output_btn.top());
        assert!(output_btn.bottom() - voice_room.top() < px(110.));
        assert!(window.find("channel-voice-status").visible());
    });
    visual.update(|window, cx| {
        window.hover("output", cx);
    });
    visual.run_until_parked();
    visual
        .executor()
        .advance_clock(std::time::Duration::from_millis(200));
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        let volume_slider = window.find("quick-volume").bounds();
        assert!(volume_slider.size.width > px(150.));
        window.click("slider-bar-container", cx);
    });
    visual.run_until_parked();
    let volume = visual.update(|window, cx| {
        let volume = model.read(cx).profile.preferences.output_volume;
        assert!(
            (35..=65).contains(&volume),
            "expected midpoint volume, got {volume}"
        );

        window.click("dock-settings", cx);
        window.render_frame(cx);
        assert!(window.try_find("quick-volume").is_none());
        window.click(("settings-page", SettingsPage::Appearance as usize), cx);
        window.click("page-animations", cx);
        assert!(!model.read(cx).profile.preferences.page_animations);
        assert!(cx.reduce_motion());
        window.click("settings-back", cx);
        window.render_frame(cx);
        assert!(window.find("output").visible());
        assert!(window.find("channel-voice-status").visible());
        window.click("channel-voice-status", cx);
        assert!(model.read(cx).panel == Panel::Settings);
        assert!(model.read(cx).settings_page == SettingsPage::Input);
        window.click("settings-back", cx);
        assert_eq!(model.read(cx).current_room(), Some(1));
        assert_eq!(model.read(cx).profile.preferences.output_volume, volume);
        volume
    });
    let saved = ProfileStore::open(temp.path().to_owned())
        .unwrap()
        .profile()
        .unwrap();
    assert_eq!(saved.preferences.output_volume, volume);
    assert!(!saved.preferences.page_animations);
}

#[gpui_kit::test]
fn simplified_bottom_left_splits_whisper_volume_and_voice_controls(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;

    let (model, visual, _temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(690.)));
    let (mic_center, output_center) = visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.snapshot.as_mut().unwrap().members[0].role = Role::Owner;
            this.status.transmitting = true;
            this.status.incoming_whispers.insert(2);
            this.network = Some(pigeon_client::NetworkStats {
                rtt_ms: 24,
                sent_packets: 100,
                lost_packets: 0,
                voice_sent: 10,
                voice_received: 10,
            });
            cx.notify();
        });
        window.render_frame(cx);

        let room_pill = window.find("current-voice-room").bounds();
        let dock_settings = window.find("dock-settings").bounds();
        let mic_btn = window.find("mic").bounds();
        let output_btn = window.find("output").bounds();
        assert!(window.try_find("incoming-whisper-banner").is_none());
        assert!(window.try_find("member-actions").is_none());
        assert!(window.try_find("quick-volume-toggle").is_none());
        assert!(dock_settings.right() < mic_btn.left());
        assert!(output_btn.bottom() - room_pill.top() < px(110.));
        window.click("dock-center", cx);
        assert!(window.find("incoming-whisper-banner").visible());
        window.click("center-back", cx);

        // Single-clicking toggles mute / deafen directly.
        window.click("mic", cx);
        assert!(model.read(cx).mic_muted);
        window.click("output", cx);
        assert!(model.read(cx).deafened);
        window.click("output", cx);
        assert!(!model.read(cx).deafened);
        (mic_btn.center(), output_btn.center())
    });

    // Hovering mic reveals only the compact microphone volume slider.
    visual.simulate_mouse_move(mic_center, None, Default::default());
    visual.update(|window, cx| window.render_frame(cx));
    visual
        .executor()
        .advance_clock(std::time::Duration::from_millis(160));
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("quick-input-volume").visible());
        assert!(window.try_find("quick-volume").is_none());
        assert!(window.try_find("quick-input-settings").is_none());
    });

    // Quickly moving from mic to output swaps immediately without overlapping both cards.
    visual.simulate_mouse_move(output_center, None, Default::default());
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("quick-volume").visible());
        assert!(window.try_find("quick-input-volume").is_none());
        assert!(window.try_find("quick-volume-test").is_none());
        assert!(window.try_find("quick-volume-settings").is_none());
    });

    // Quickly moving back to mic swaps immediately in the reverse direction as well.
    visual.simulate_mouse_move(mic_center, None, Default::default());
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("quick-input-volume").visible());
        assert!(window.try_find("quick-volume").is_none());
    });

    // Moving away closes the volume card after the close grace delay.
    visual.simulate_mouse_move(gpui_kit::point(px(10.), px(10.)), None, Default::default());
    visual.update(|window, cx| window.render_frame(cx));
    visual
        .executor()
        .advance_clock(std::time::Duration::from_millis(300));
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("quick-input-volume").is_none());
        assert!(window.try_find("quick-volume").is_none());

        // Channel delete opens an in-app GPUI AlertDialog inside the ChannelEditor sub-window.
        model.update(cx, |this, cx| {
            this.edit_room(Some(2), None, window, cx);
            cx.notify();
        });
    });
    with_subwindow(visual, &model, &SubWindowKey::ChannelEditor, |w, cx| {
        w.click("delete-channel", cx);
        w.render_frame(cx);
        assert!(w.has_active_dialog(cx));
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(!w.has_active_dialog(cx));
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        assert!(model.read(cx).has_subwindow(&SubWindowKey::ChannelEditor));
        window.render_frame(cx);
        window.click("own-member", cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("popup-menu").visible());
    });
}

pub(crate) fn snapshot() -> Snapshot {
    Snapshot {
        profile: Default::default(),
        max_sessions: pigeon_protocol::DEFAULT_MAX_SESSIONS,
        active_transport: Default::default(),
        access: Default::default(),
        chat: pigeon_protocol::ChatPolicy {
            voice: true,
            text: true,
            direct: true,
            search: true,
            ..Default::default()
        },
        history_days: 7,
        unread: vec![],
        server: "Local test".into(),
        me: "local".into(),
        room: Some(1),
        epoch: 1,
        member_tools: true,
        activity: true,
        management: true,
        password_required: false,
        tools: Some(Box::<CommunityTools>::default()),
        files: None,
        channels: [(1, "Lobby"), (2, "Room")]
            .into_iter()
            .map(|(id, name)| ChannelView {
                channel: Channel {
                    id,
                    parent: None,
                    name: name.into(),
                    topic: String::new(),
                    capacity: 0,
                    access: Access::default(),
                    lifetime: Default::default(),
                    description: String::new(),
                    category: false,
                    text_only: false,
                    voice_kbps: None,
                    position: id,
                },
                can_join: true,
                can_speak: true,
                can_chat: true,
            })
            .collect(),
        members: [(1, "local", "Local"), (2, "remote", "Remote")]
            .into_iter()
            .map(|(voice_id, id, name)| Member {
                id: id.into(),
                voice_id,
                name: name.into(),
                role: Role::Guest,
                room: Some(1),
                server_muted: false,
                mic_muted: false,
                deafened: false,
                away: None,
                description: String::new(),
                avatar: None,
                voice_granted: false,
            })
            .collect(),
    }
}

#[gpui_kit::test]
fn community_panels_keep_call_and_draft_at_minimum_size(cx: &mut TestAppContext) {
    let (model, visual, _temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            let state = this.snapshot.as_mut().unwrap();
            state.members[0].role = Role::Owner;
            let tools = state.tools.as_mut().unwrap();
            tools.announcement = "周六晚八点集合".into();
            tools.receivers.push(2);
            tools.locked.push(2);
            this.set_compose("未发送的草稿", window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("dock-center", cx);
        window.click("read-announcement", cx);
    });
    with_subwindow(visual, &model, &SubWindowKey::Bulletin, |w, _| {
        assert!(w.find("publish").visible());
    });
    visual.update(|window, cx| {
        window.click("center-back", cx);
        window.render_frame(cx);
        assert!(window.try_find("read-announcement").is_none());
        window.click("voice-list-button", cx);
    });
    with_subwindow(visual, &model, &SubWindowKey::VoiceList, |w, _| {
        assert!(w.find("toggle-commander").visible());
        assert!(w.find(("target", 2usize)).bounds().right() <= w.viewport_size().width);
    });
    visual.update(|window, cx| {
        assert!(window.try_find("search-history").is_none());
        model.update(cx, |this, cx| {
            let mut text = this.snapshot.as_ref().unwrap().channels[0].clone();
            text.channel.text_only = true;
            text.channel.id = 3;
            this.snapshot.as_mut().unwrap().channels.push(text);
            this.select_channel(3, window, cx);
            this.text_ready = Some(3);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("search-history", cx);
    });
    with_subwindow(visual, &model, &SubWindowKey::Search, |w, cx| {
        w.click("search-submit", cx);
        assert!(model.read(cx).notice.as_deref().unwrap().contains("80"));
    });
    visual.update(|window, cx| {
        window.click(("room", 2usize), cx);
        window.click("join-room", cx);
    });
    with_subwindow(visual, &model, &SubWindowKey::Unlock(2), |w, cx| {
        w.click("unlock-room", cx);
        assert!(model.read(cx).notice.as_deref().unwrap().contains("密码"));
    });
    visual.update(|window, cx| {
        window.click("current-voice-room", cx);
        assert_eq!(model.read(cx).current_room(), Some(1));
        assert_eq!(
            model.read(cx).fields.compose.read(cx).value().as_str(),
            "未发送的草稿"
        );
        model.update(cx, |this, cx| {
            this.snapshot.as_mut().unwrap().tools = None;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("voice-list-button").is_none());
        assert!(window.try_find("search-history").is_none());
    });
}

#[gpui_kit::test]
fn drag_self_respects_locked_rooms_and_prevents_cycle_reparenting(cx: &mut TestAppContext) {
    use crate::community::{ChannelDropZone, TreeDrag};
    let (model, visual, _temp, _runtime) = client(cx);
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            let state = this.snapshot.as_mut().unwrap();
            state.members[0].role = Role::Admin;
            state.channels[1].channel.parent = Some(1);
            state.tools.as_mut().unwrap().locked.push(2);
            // Dragging parent 1 into its own child 2 must be rejected.
            this.drop_room_at(1, ChannelDropZone::Into(2));
            assert!(this.notice.as_deref().unwrap().contains("子频道"));
            this.drop_on_room(&TreeDrag::User(1, "Local".into()), 2, window, cx);
            assert_eq!(this.current_room(), Some(1));
            assert_eq!(this.selected, Some(2));
        });
    });
    with_subwindow(visual, &model, &SubWindowKey::Unlock(2), |w, _| {
        assert!(w.find("unlock-room").visible());
    });
}

#[gpui_kit::test]
fn offline_mail_is_unified_with_direct_messages(cx: &mut TestAppContext) {
    let (model, visual, _temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(690.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            let state = this.snapshot.as_mut().unwrap();
            state.chat.mail = true;
            state.tools.as_mut().unwrap().mail_days = 7;
            state.members[0].role = Role::Member;
            state
                .tools
                .as_mut()
                .unwrap()
                .offline
                .push(pigeon_protocol::OfflineMember {
                    id: "offline-peer".into(),
                    name: "OfflinePeer".into(),
                    last_seen: None,
                    role: Role::Guest,
                    server_muted: false,
                });
            this.control(pigeon_protocol::ServerFrame::Mailbox {
                letters: vec![pigeon_protocol::Letter {
                    id: 9,
                    sender: "offline-peer".into(),
                    name: "OfflinePeer".into(),
                    text: "离线留言内容".into(),
                    read: false,
                    sent_at: 1,
                }],
            });
            cx.notify();
        });
        window.render_frame(cx);
        // No standalone inbox button in toolbar; unread badge lives on unified Directs rail button.
        assert!(window.try_find("mail-button").is_none());
        assert!(window.find("dock-directs-badge").visible());
        assert_eq!(model.read(cx).total_direct_unread(), 1);
        window.click("private-nav-offline-peer", cx);
        window.render_frame(cx);
        assert_eq!(
            model.read(cx).private_active.as_deref(),
            Some("offline-peer")
        );
        assert!(window.try_find("leave-mail").is_none());
        assert!(window.find("letter-row-9").visible());
        assert_eq!(model.read(cx).total_direct_unread(), 0);
        assert!(window.try_find("dock-directs-badge").is_none());
        // Right-clicking the offline letter opens the DM context menu.
        window.right_click("letter-row-9", cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("popup-menu").visible());
    });
}

#[gpui_kit::test]
fn receive_agc_toggle_and_member_slider_persist(cx: &mut TestAppContext) {
    use gpui_kit::{MouseButton, point};
    let (model, visual, temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(790.)));
    visual.update(|window, cx| {
        window.render_frame(cx);
        window.right_click("member-remote", cx);
    });
    visual.run_until_parked();
    let bar = visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("slider-bar-container").visible());
        window.find("slider-bar-container").bounds()
    });
    assert!(bar.size.width > px(110.));
    let pos = |fraction: f32| point(bar.origin.x + bar.size.width * fraction, bar.center().y);
    visual.simulate_mouse_down(pos(1.0 / 3.0), MouseButton::Left, Default::default());
    visual.simulate_mouse_move(pos(0.4), Some(MouseButton::Left), Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_move(pos(0.9), Some(MouseButton::Left), Default::default());
    visual.simulate_mouse_up(pos(0.9), MouseButton::Left, Default::default());
    visual.run_until_parked();
    visual.update(|w, cx| {
        let actual = model.read(cx).contact("remote").unwrap().volume();
        assert!(
            (255..=290).contains(&actual),
            "unexpected slider volume {actual}"
        );
        w.render_frame(cx);
        assert!(w.find("popup-menu").visible());
        w.press("escape", cx);
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            this.show_member("remote".into(), cx);
            cx.notify();
        });
        w.render_frame(cx);
    });
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::Member("remote".into()),
        |w, cx| {
            assert!(w.find("slider-bar-container").visible());
            w.click("slider-bar-container", cx);
            w.render_frame(cx);
            w.press("home", cx);
        },
    );
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::Member("remote".into()),
        |w, cx| {
            assert_eq!(model.read(cx).contact("remote").unwrap().volume(), 0);
            w.press("end", cx);
        },
    );
    visual.run_until_parked();
    visual.update(|_, cx| {
        assert_eq!(model.read(cx).contact("remote").unwrap().volume(), 300);
    });
    visual.update(|w, cx| {
        w.click("dock-settings", cx);
        w.click(("settings-page", SettingsPage::Output as usize), cx);
        assert!(voice_options(&model.read(cx).profile.preferences).receive_agc);
        w.click("receive-agc", cx);
        assert!(!voice_options(&model.read(cx).profile.preferences).receive_agc);
    });
    let saved = ProfileStore::open(temp.path().into())
        .unwrap()
        .profile()
        .unwrap();
    assert!(!saved.preferences.receive_agc);
    assert_eq!(
        saved.contacts["local-test-fingerprint"]["remote"].volume(),
        300
    );
}

#[gpui_kit::test]
fn local_contacts_follow_the_server_certificate_and_survive_reload(cx: &mut TestAppContext) {
    let (model, visual, temp, _runtime) = client(cx);
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.show_member("remote".into(), cx);
            cx.notify();
        });
        window.render_frame(cx);
    });
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::Member("remote".into()),
        |w, cx| {
            w.click("favorite-member", cx);
        },
    );
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.set_member_volume("remote", 125);
            this.toggle_member_mute("remote");
            let pin = this.profile.pins.get_mut(&this.profile.address).unwrap();
            *pin = "other".into();
            assert!(this.contact("remote").is_none());
            this.profile.pins.insert(
                this.profile.address.clone(),
                "local-test-fingerprint".into(),
            );
            cx.notify();
        });
        let stored = ProfileStore::open(temp.path().into())
            .unwrap()
            .profile()
            .unwrap();
        let entry = &stored.contacts["local-test-fingerprint"]["remote"];
        assert!(entry.favorite && entry.muted);
        assert_eq!(entry.volume(), 125);
        window.render_frame(cx);
        window.click("contacts-button", cx);
    });
    with_subwindow(visual, &model, &SubWindowKey::Contacts, |w, cx| {
        w.click("contact-reset-remote", cx);
        let entry = model.read(cx).contact("remote").unwrap();
        assert!(entry.favorite && !entry.muted);
        assert_eq!(entry.volume(), 100);
        w.click("contact-star-remote", cx);
        assert!(model.read(cx).contact("remote").is_none());
    });
}

#[gpui_kit::test]
fn file_controls_cards_keyboard_and_privacy(cx: &mut TestAppContext) {
    use gpui_kit::{ClipboardEntry, ClipboardItem, ExternalPaths};
    use pigeon_protocol::{ServerFrame, files::*};
    let (model, visual, temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(790.), px(510.)));
    let id = uuid::Uuid::new_v4();
    let ticket = uuid::Uuid::new_v4();
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("files-open").visible());
        assert!(model.read(cx).file_block().is_some());
        model.update(cx, |w, cx| {
            let s = w.snapshot.as_mut().unwrap();
            s.files = Some(vec!["local".into(), "remote".into()]);
            s.members[0].role = Role::Owner;
            w.control(ServerFrame::from(FileEvent::Status {
                policy: Box::new(Policy::default()),
                activity: None,
            }));
            assert!(w.file_block().is_some());
            w.control(
                FileEvent::Status {
                    policy: Box::new(Policy {
                        enabled: true,
                        documents: true,
                        ..Default::default()
                    }),
                    activity: Some(Default::default()),
                }
                .into(),
            );
            assert!(w.file_block().is_some());
            w.snapshot.as_mut().unwrap().channels[1].channel.text_only = true;
            w.selected = Some(2);
            w.text_ready = Some(2);
            assert_eq!(w.file_block(), None);
            w.control(
                FileEvent::Published(Card {
                    file: Offer {
                        id,
                        name: "test.txt".into(),
                        target: Target::Room(2),
                        size: 1024,
                        route: Route::Direct,
                        caption: "测试说明".into(),
                        sha256: "a".repeat(64),
                        width: None,
                        height: None,
                    },
                    author: "Remote".into(),
                    sender: "remote".into(),
                    created: 1,
                    expires: i64::MAX,
                    unavailable: None,
                })
                .into(),
            );
            w.control(FileEvent::Queued { id, ticket }.into());
            w.file_progress(pigeon_client::transfer::Progress {
                id,
                ticket,
                bytes: 512,
                speed: 256,
                error: None,
                saved: false,
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("send").bounds().right() < window.viewport_size().width);
        window.press("ctrl-j", cx);
        assert!(model.read(cx).panel == Panel::Chat);
    });
    with_subwindow(visual, &model, &SubWindowKey::Transfers, |w, cx| {
        assert!(w.find("file-order").visible());
        w.click("file-order", cx);
        w.press("escape", cx);
    });
    visual.run_until_parked();
    visual.update(|window, cx| {
        assert!(!model.read(cx).has_subwindow(&SubWindowKey::Transfers));
        assert!(model.read(cx).panel == Panel::Chat);
        let path = temp.path().join("drop.dat");
        std::fs::write(&path, [1u8; 4]).unwrap();
        cx.write_to_clipboard(ClipboardItem {
            entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                vec![path].into(),
            ))],
        });
        window.press("ctrl-v", cx);
        assert!(model.read(cx).panel == Panel::Chat);
        model.update(cx, |w, cx| {
            w.file_progress(pigeon_client::transfer::Progress {
                id,
                ticket,
                bytes: 0,
                speed: 0,
                error: Some("校验失败".into()),
                saved: false,
            });
            assert_eq!(w.files.states[&id], "校验失败");
            w.disconnect(window, cx);
            assert!(w.files.states.is_empty());
            assert!(w.files.policy.is_none());
        });
    });
}

#[gpui_kit::test]
fn desktop_file_picker_to_verified_save_while_hidden(cx: &mut TestAppContext) {
    use gpui_kit::{Focusable, WindowVisibility};
    use pigeon_protocol::{Command, files::*};
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    let (model, visual, dir, rt) = client(cx);
    // This integration test uses real QUIC, disk I/O and a Tokio image worker.
    // Let its completions wake GPUI. The waits below still have wall-clock deadlines.
    visual.executor().allow_parking();
    let _entry = rt.enter();
    let server = Arc::new(
        pigeon_server::Server::open(&dir.path().join("server"), "127.0.0.1:0".parse().unwrap())
            .unwrap(),
    );
    let worker = server.clone();
    let serve = rt.spawn(async move { worker.serve().await });
    let addr = server.local_addr().unwrap().to_string();
    visual.simulate_resize(size(px(1180.), px(860.)));
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            this.disconnect(w, cx);
            this.profile
                .pins
                .insert(addr.clone(), server.fingerprint.clone());
            set(&this.fields.address, &addr, w, cx);
            this.connect_fields(w, cx);
            this.profile.preferences.page_animations = false;
        })
    });
    let wait = |visual: &mut VisualTestContext, check: &dyn Fn(&Workspace) -> bool| {
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            visual.executor().advance_clock(Duration::from_millis(65));
            visual.run_until_parked();
            if visual.update(|_, cx| check(model.read(cx))) {
                break;
            }
            if Instant::now() > until {
                let notice = visual.update(|_, cx| model.read(cx).notice.clone());
                panic!("GPUI timed out, {notice:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    wait(visual, &|w| w.files.policy.is_some());
    visual.update(|_, cx| {
        model.update(cx, |this, _| {
            this.request(
                Command::ClaimOwner {
                    token: server.owner_token.clone().unwrap(),
                },
                None,
            );
        })
    });
    wait(visual, &|w| w.me().is_some_and(|u| u.role == Role::Owner));
    visual.update(|_, cx| {
        model.update(cx, |this, _| {
            this.open_community();
            this.request(
                Command::ConfigureChat {
                    policy: pigeon_protocol::ChatPolicy {
                        text: true,
                        ..Default::default()
                    },
                },
                None,
            );
            let p = Policy {
                enabled: true,
                documents: true,
                images: true,
                previews: true,
                store: true,
                downloads: true,
                ..Default::default()
            };
            this.request(
                FileRequest::Configure {
                    policy: Box::new(p),
                    finish_existing: false,
                }
                .into(),
                None,
            );
        })
    });
    wait(visual, &|w| {
        w.text_ready == Some(DEFAULT_TEXT) && w.file_block().is_none()
    });
    let src = dir.path().join("GPUI.png");
    let dest = dir.path().join("received.png");
    image::RgbaImage::new(800, 600).save(&src).unwrap();
    visual.update(|w, cx| {
        w.render_frame(cx);
        w.click("attach-file", cx);
    });
    assert!(visual.did_prompt_for_paths());
    visual.simulate_path_prompt_response(|opts| {
        assert!(opts.multiple);
        Some(vec![src.clone()])
    });
    let start = Instant::now();
    loop {
        visual.run_until_parked();
        if visual.update(|w, cx| {
            w.render_frame(cx);
            w.try_find("publish-files").is_some()
        }) {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(4));
        std::thread::sleep(Duration::from_millis(15));
    }
    visual.update(|w, cx| {
        w.click(("choose-route", 2usize), cx);
        w.click("publish-files", cx);
    });
    wait(visual, &|w| w.files.states.values().any(|s| s == "已完成"));
    visual.update(|w, cx| {
        w.render_frame(cx);
        w.click(("expand-image", 0usize), cx);
    });
    with_subwindow(visual, &model, &SubWindowKey::Media, |w, cx| {
        assert!(w.find("viewer-canvas").visible());
        assert!(w.try_find("media-close").is_none());
        w.click("zoom-in", cx);
        w.render_frame(cx);
        assert!(w.find("zoom-fit").visible());
        w.press("escape", cx);
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        w.render_frame(cx);
        w.click(("save-file", 0usize), cx);
    });
    assert!(visual.did_prompt_for_new_path());
    visual.simulate_new_path_selection(|_| Some(dest.clone()));
    visual.run_until_parked();
    visual.simulate_visibility_change(WindowVisibility::Hidden);
    wait(visual, &|_| dest.exists());
    visual.simulate_visibility_change(WindowVisibility::Visible);
    assert_eq!(std::fs::read(&dest).unwrap(), std::fs::read(&src).unwrap());
    visual.update(|_, cx| {
        model.update(cx, |this, _| {
            let mut policy = this.files.policy.clone().unwrap();
            policy.channel_media = Some(ChannelMedia {
                images: true,
                ..Default::default()
            });
            policy.store = false;
            policy.downloads = false;
            policy.previews = false;
            this.file_request(FileRequest::Configure {
                policy: Box::new(policy),
                finish_existing: false,
            });
        })
    });
    wait(visual, &|ws| {
        ws.files
            .policy
            .as_ref()
            .is_some_and(|p| p.channel_media.is_some())
    });
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.set_compose("cached post", w, cx);
            ws.send_text(w, cx);
        })
    });
    wait(visual, &|ws| {
        ws.messages
            .get(&DEFAULT_TEXT)
            .is_some_and(|m| m.values().any(|m| m.text == "cached post"))
    });
    // Re-enter the text channel in a fresh connection. No local source,
    // path prompt or explicit file accept should be needed for the thumbnail.
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            this.disconnect(w, cx);
            let db = dir.path().join("channel-cache.sqlite3");
            assert!(db.is_file());
            this.cache = crate::cache::Cache::new(db, 2048);
            set(&this.fields.address, &addr, w, cx);
            this.connect_fields(w, cx);
        })
    });
    wait(visual, &|ws| {
        ws.text_ready == Some(DEFAULT_TEXT) && !ws.files.previews.is_empty()
    });
    visual.update(|w, cx| {
        let files = &model.read(cx).files;
        assert!(files.sources.is_empty());
        assert!(
            files
                .progress
                .values()
                .any(|p| p.saved && p.ticket.is_nil()),
            "expected local hit, cache failed={}",
            model.read(cx).cache.failed
        );
        assert!(
            model
                .read(cx)
                .messages
                .get(&DEFAULT_TEXT)
                .is_some_and(|log| log.values().any(|m| m.text == "cached post"))
        );
        w.render_frame(cx);
        let media = w.find(("expand-image", 0usize));
        assert!(media.visible());
        let bounds = media.bounds();
        assert!(
            bounds.size.width > px(220.) && bounds.size.height > px(100.),
            "{bounds:?}"
        );
        assert!(
            (f32::from(bounds.size.width) / f32::from(bounds.size.height) - 4. / 3.).abs() < 0.03,
            "{bounds:?}"
        );
    });
    assert!(!visual.did_prompt_for_new_path());
    let position = visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            this.open_community();
            cx.notify();
        });
        w.render_frame(cx);
        w.find("message-feed").bounds().center()
    });
    visual.simulate_event(gpui_kit::FileDropEvent::Entered {
        position,
        paths: gpui_kit::ExternalPaths(vec![src.clone(), dest.clone()].into()),
    });
    visual.simulate_event(gpui_kit::FileDropEvent::Pending { position });
    visual.simulate_event(gpui_kit::FileDropEvent::Submit { position });
    wait(visual, &|w| {
        w.panel == Panel::Chat && w.files.drafts.len() == 2
    });
    visual.update(|w, cx| {
        w.press("escape", cx);
        let mut png = std::io::Cursor::new(vec![]);
        image::RgbaImage::new(3, 3)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let screenshot = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png.into_inner());
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&screenshot));
        model
            .read(cx)
            .fields
            .compose
            .read(cx)
            .focus_handle(cx)
            .focus(w, cx);
        w.render_frame(cx);
        w.press("ctrl-v", cx);
        assert_eq!(
            model.read(cx).files.busy + model.read(cx).files.drafts.len(),
            3,
            "paste event did not stage screenshot"
        );
    });
    wait(visual, &|w| w.panel == Panel::Chat);
    let start = Instant::now();
    loop {
        visual.run_until_parked();
        if visual.update(|w, cx| {
            w.render_frame(cx);
            w.try_find(("unstage", 2usize)).is_some()
        }) {
            break;
        }
        if start.elapsed() > Duration::from_secs(6) {
            visual.update(|_, cx| {
                let ws = model.read(cx);
                panic!(
                    "missing drafts, count {}, busy {}, reason {:?}",
                    ws.files.drafts.len(),
                    ws.files.busy,
                    ws.files.problem
                );
            });
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    visual.update(|w, cx| {
        model.update(cx, |this, cx| this.set_compose("album\n\ncaption", w, cx));
        w.render_frame(cx);
        w.click("send", cx);
    });
    wait(visual, &|ws| {
        ws.files.drafts.is_empty()
            && ws
                .files
                .cards
                .values()
                .filter(|c| c.file.caption == "album\n\ncaption" && c.expires > 0)
                .count()
                == 3
    });
    // Revoking a media type must evict its existing auto-download and thumbnail,
    // even when other channel file types are still permitted.
    let preview_path = visual.update(|_, cx| {
        model.update(cx, |ws, _| {
            let cached = *ws.files.progress.iter().find(|(_, p)| p.saved).unwrap().0;
            let path = ws.files.local_media(cached).unwrap().clone();
            assert!(path.is_file());
            let mut policy = ws.files.policy.clone().unwrap();
            policy.channel_media = Some(ChannelMedia {
                files: true,
                ..Default::default()
            });
            ws.file_request(FileRequest::Configure {
                policy: Box::new(policy),
                finish_existing: false,
            });
            path
        })
    });
    wait(visual, &|ws| {
        ws.files.cards.is_empty() && ws.files.previews.is_empty()
    });
    assert!(!preview_path.exists());
    visual.update(|w, cx| model.update(cx, |this, cx| this.disconnect(w, cx)));
    rt.block_on(server.shutdown());
    serve.abort();
}

#[gpui_kit::test]
fn bookmarks_connections_and_server_settings_flows(cx: &mut TestAppContext) {
    let (model, visual, temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(820.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.snapshot.as_mut().unwrap().channels[1]
                .channel
                .text_only = true;
            this.profile
                .pins
                .insert("192.0.2.10:49000".into(), "a".repeat(64));
            this.open_settings(SettingsPage::Connections);
            cx.notify();
        });
        window.render_frame(cx);

        // Quick-bookmark current server when online and not yet saved.
        assert!(window.find("bookmark-current-server").visible());
        assert!(window.try_find("save-bookmark").is_none());
        window.click("bookmark-current-server", cx);
        assert_eq!(model.read(cx).profile.bookmarks.len(), 1);
        assert_eq!(model.read(cx).profile.bookmarks[0].name, "Local test");
        assert!(window.try_find("bookmark-current-server").is_none());

        // Add form opens on demand and Esc cancels only the form, staying in Settings.
        window.click("add-bookmark", cx);
        assert!(window.find("save-bookmark").visible());
        window.press("escape", cx);
        assert!(model.read(cx).panel == Panel::Settings);
        assert!(window.try_find("save-bookmark").is_none());

        // Add a second bookmark programmatically via form fields and save.
        window.click("add-bookmark", cx);
        model.update(cx, |this, cx| {
            this.profile.bookmarks.push(Bookmark {
                address: "192.0.2.10:49000".into(),
                name: "Backup Squad".into(),
                nickname: Some("Pigeon".into()),
                default_channel: Some(5),
            });
            this.settings.clear(window, cx);
            this.persist();
            cx.notify();
        });
        window.render_frame(cx);

        // Reorder second bookmark up to position 0 and verify persistence.
        window.click(("move-bookmark-up", 1usize), cx);
        assert_eq!(model.read(cx).profile.bookmarks[0].name, "Backup Squad");
        assert_eq!(model.read(cx).profile.bookmarks[1].name, "Local test");

        // Inline editing on current server bookmark exposes human-readable channel picker.
        window.click(("edit-bookmark", 1usize), cx);
        assert!(window.find("choose-bookmark-channel").visible());
        window.click("choose-bookmark-channel", cx);
        window.click(("bookmark-channel", 2usize), cx);
        window.click("save-bookmark", cx);
        assert_eq!(model.read(cx).profile.bookmarks[1].default_channel, Some(2));
        assert!(window.try_find("save-bookmark").is_none());

        // Two-step removal prevents accidental deletion and supports cancel.
        window.click(("remove-bookmark", 0usize), cx);
        assert_eq!(model.read(cx).profile.bookmarks.len(), 2);
        assert!(window.find(("cancel-remove-bookmark", 0usize)).visible());
        window.click(("cancel-remove-bookmark", 0usize), cx);
        assert_eq!(model.read(cx).profile.bookmarks.len(), 2);
        window.click(("remove-bookmark", 0usize), cx);
        window.click(("remove-bookmark", 0usize), cx);
        assert_eq!(model.read(cx).profile.bookmarks.len(), 1);
        assert_eq!(model.read(cx).profile.bookmarks[0].name, "Local test");

        // Trusted server certificates can be expanded and inactive pins removed with 2-step confirm.
        window.click("toggle-trusted-pins", cx);
        assert!(window.find(("remove-pin", 1usize)).visible());
        window.click(("remove-pin", 1usize), cx);
        assert!(model.read(cx).profile.pins.contains_key("192.0.2.10:49000"));
        window.click(("remove-pin", 1usize), cx);
        assert!(!model.read(cx).profile.pins.contains_key("192.0.2.10:49000"));

        // Bridge link opens the independent Current Server settings sub-window.
        window.click("goto-server-settings", cx);
    });
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, _| {
        assert!(w.find("owner-claim").visible());
        assert!(w.find("server-edit-bookmark").visible());
    });
    visual.update(|window, cx| {
        // Narrow window horizontal bounds check for Connections page.
        window.click(("settings-page", SettingsPage::Connections as usize), cx);
        window.click(("edit-bookmark", 0usize), cx);
        assert!(window.find("bookmark-clear-channel").visible());
        window.click("bookmark-clear-channel", cx);
        window.click("save-bookmark", cx);
        assert_eq!(model.read(cx).profile.bookmarks[0].default_channel, None);
        window.click(("edit-bookmark", 0usize), cx);
        window.click("choose-bookmark-channel", cx);
        window.click(("bookmark-channel", 2usize), cx);
        window.click("save-bookmark", cx);
        assert_eq!(model.read(cx).profile.bookmarks[0].default_channel, Some(2));
    });

    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|window, cx| {
        window.render_frame(cx);
        for id in [
            "add-bookmark",
            "goto-server-settings",
            "toggle-trusted-pins",
        ] {
            assert!(window.find(id).bounds().right() <= window.viewport_size().width);
        }
        assert!(
            window.find(("use-bookmark", 0usize)).bounds().right() <= window.viewport_size().width
        );
        // Clicking "返回服务器" on the currently connected bookmark returns to community.
        window.click(("use-bookmark", 0usize), cx);
        assert!(model.read(cx).panel == Panel::Chat);

        // Going offline renders the clean offline state on Current Server.
        model.update(cx, |this, cx| {
            this.disconnect(window, cx);
            this.open_settings(SettingsPage::Server);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("server-goto-connect").visible());
        assert!(window.find("server-goto-bookmarks").visible());
        assert!(
            window.find("server-goto-connect").bounds().right() <= window.viewport_size().width
        );
    });

    let saved = ProfileStore::open(temp.path().to_owned())
        .unwrap()
        .profile()
        .unwrap();
    assert_eq!(saved.bookmarks.len(), 1);
    assert_eq!(saved.bookmarks[0].default_channel, Some(2));
    assert!(!saved.pins.contains_key("192.0.2.10:49000"));
}

#[gpui_kit::test]
fn settings_help_appears_only_while_hovering_the_question_mark(cx: &mut TestAppContext) {
    let (model, visual, _dir, _runtime) = client(cx);
    visual.simulate_resize(size(px(790.), px(900.)));
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.open_settings(SettingsPage::Notifications);
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.try_find("help-tooltip").is_none());
    });
    for language in [
        pigeon_client::Language::English,
        pigeon_client::Language::SimplifiedChinese,
    ] {
        crate::i18n::apply(language);
        let (target, control) = visual.update(|w, cx| {
            w.render_frame(cx);
            let help = w
                .find((gpui_kit::ElementId::from("help"), "sound-pack"))
                .bounds();
            (help.center(), w.find("import-sound-pack").bounds().center())
        });
        for (point, visible) in [(target, true), (control, false)] {
            visual.simulate_mouse_move(point, None, Default::default());
            visual.run_until_parked();
            visual
                .executor()
                .advance_clock(std::time::Duration::from_millis(850));
            visual.run_until_parked();
            visual.update(|w, cx| {
                w.render_frame(cx);
                let tip = w.try_find("help-tooltip");
                assert_eq!(tip.is_some(), visible);
                if let Some(tip) = tip {
                    let bounds = tip.bounds();
                    assert!(bounds.size.width <= px(280.));
                    assert!(bounds.size.height > px(19.));
                    assert!(bounds.right() <= w.viewport_size().width);
                }
            });
        }
    }
}

#[gpui_kit::test]
fn settings_notifications_stack_vertically_and_identity_tabs_switch(cx: &mut TestAppContext) {
    let (model, visual, _temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(790.), px(900.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.open_settings(SettingsPage::Notifications);
            cx.notify();
        });
        window.render_frame(cx);
        let import = window.find("import-sound-pack").bounds();
        assert!(import.top() >= window.find("sounds-enabled").bounds().bottom());
        assert!(import.right() <= window.viewport_size().width);
        let channel_join = window.find("sounds-channel-joined").bounds();
        let peer_channel_join = window.find("sounds-peer-channel-joined").bounds();
        let pokes = window.find("sounds-pokes").bounds();
        let direct = window.find("sounds-direct").bounds();
        let mentions = window.find("sounds-mentions").bounds();
        let mic_off = window.find("sounds-mic-off").bounds();
        let mic_on = window.find("sounds-mic-on").bounds();
        assert!(peer_channel_join.top() >= channel_join.bottom());
        assert!(pokes.top() >= peer_channel_join.bottom());
        assert!(direct.top() >= pokes.bottom());
        assert!(mentions.top() >= direct.bottom());
        assert!(mic_off.top() >= mentions.bottom());
        assert!(mic_on.top() >= mic_off.bottom());
        assert!(peer_channel_join.right() <= window.viewport_size().width);
        assert!(direct.right() <= window.viewport_size().width);
        assert!(mic_off.right() <= window.viewport_size().width);
        assert!(mic_on.right() <= window.viewport_size().width);

        window.click(("settings-page", SettingsPage::Identity as usize), cx);
        assert!(window.find("export-id").visible());
        assert!(window.try_find("import-id").is_none());
        window.click("identity-mode-import", cx);
        assert!(window.find("import-id").visible());
        assert!(window.try_find("export-id").is_none());
        assert!(window.find("import-id").bounds().right() <= window.viewport_size().width);
    });
}

#[gpui_kit::test]
fn rail_click_previews_double_click_connects_and_interrupts_stuck_dial(cx: &mut TestAppContext) {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    let (model, visual, dir, rt) = client(cx);
    let _entry = rt.enter();
    let server = Arc::new(
        pigeon_server::Server::open(
            &dir.path().join("switch-server"),
            "127.0.0.1:0".parse().unwrap(),
        )
        .unwrap(),
    );
    let worker = server.clone();
    let serve = rt.spawn(async move { worker.serve().await });
    let live_addr = server.local_addr().unwrap().to_string();
    // Bind a UDP socket that never replies so QUIC dialing stays stuck in Connecting/Retry.
    let blackhole = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let dead_addr = blackhole.local_addr().unwrap().to_string();

    visual.simulate_resize(size(px(1120.), px(760.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.disconnect(window, cx);
            this.profile.preferences.page_animations = false;
            this.profile
                .pins
                .insert(live_addr.clone(), server.fingerprint.clone());
            this.profile.pins.insert(dead_addr.clone(), "0".repeat(64));
            this.profile.bookmarks = vec![
                Bookmark {
                    address: dead_addr.clone(),
                    name: "Unreachable".into(),
                    nickname: None,
                    default_channel: None,
                },
                Bookmark {
                    address: live_addr.clone(),
                    name: "Live Server".into(),
                    nickname: Some("Tester".into()),
                    default_channel: None,
                },
            ];
            cx.notify();
        });
        window.render_frame(cx);

        // Single-clicking a left-rail bookmark opens its Server Info page without connecting.
        window.click(("rail-bookmark", 0usize), cx);
        assert!(window.find("server-preview").visible());
        assert!(window.find("preview-connect").visible());
        assert!(!model.read(cx).has_link());
        assert!(matches!(model.read(cx).connection, Connection::Idle));

        // Double-clicking starts dialing the unreachable server.
        window.double_click(("rail-bookmark", 0usize), cx);
        assert!(model.read(cx).is_attempting_connection());
        assert_eq!(model.read(cx).profile.address, dead_addr);

        // Single-clicking the second bookmark shows its Server Info page without blocking,
        // while the dead server is still attempting to connect.
        window.click(("rail-bookmark", 1usize), cx);
        assert!(window.find("server-preview").visible());
        assert!(window.find("preview-connect").visible());
        assert!(model.read(cx).is_attempting_connection());
        assert_eq!(model.read(cx).profile.address, dead_addr);

        // Double-clicking the live server interrupts the stuck dial and connects to the new server.
        window.double_click(("rail-bookmark", 1usize), cx);
        assert!(model.read(cx).has_link());
        assert_eq!(model.read(cx).profile.address, live_addr);
    });

    let until = Instant::now() + Duration::from_secs(8);
    loop {
        visual.executor().advance_clock(Duration::from_millis(65));
        visual.run_until_parked();
        if visual.update(|_, cx| model.read(cx).snapshot.is_some()) {
            break;
        }
        assert!(
            Instant::now() < until,
            "failed to interrupt stuck dial and reach live server"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    visual.update(|window, cx| {
        window.render_frame(cx);
        // Once online, automatically enters the server's main text channel (without joining voice).
        assert!(model.read(cx).panel == Panel::Chat);
        assert_eq!(model.read(cx).profile.address, live_addr);
        assert_eq!(model.read(cx).current_room(), None);
        assert_eq!(model.read(cx).selected, Some(DEFAULT_TEXT));

        // Navigating away and single-clicking the ALREADY-CONNECTED server enters its interior directly
        // instead of opening the Server Info preview page.
        window.click("rail-home", cx);
        assert!(model.read(cx).panel == Panel::Connections);
        window.click(("rail-bookmark", 1usize), cx);
        assert!(model.read(cx).panel == Panel::Chat);
        assert!(window.try_find("server-preview").is_none());

        // Single-clicking an unconnected bookmark still opens its Server Info preview page.
        window.click(("rail-bookmark", 0usize), cx);
        assert!(window.find("server-preview").visible());
        window.click(("rail-bookmark", 1usize), cx);
        assert!(model.read(cx).panel == Panel::Chat);

        model.update(cx, |this, cx| this.disconnect(window, cx));
    });

    drop(blackhole);
    rt.block_on(server.shutdown());
    serve.abort();
}

#[gpui_kit::test]
fn server_password_auto_save_autofill_sync_and_settings_management(cx: &mut TestAppContext) {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    let (model, visual, dir, rt) = client(cx);
    let _entry = rt.enter();
    let server = Arc::new(
        pigeon_server::Server::open(
            &dir.path().join("pw-server"),
            "127.0.0.1:0".parse().unwrap(),
        )
        .unwrap(),
    );
    let owner_token = server.owner_token.clone().unwrap();
    let worker = server.clone();
    let serve = rt.spawn(async move { worker.serve().await });
    let addr = server.local_addr().unwrap().to_string();

    let wait_until =
        |visual: &mut VisualTestContext, label: &str, predicate: &dyn Fn(&Workspace) -> bool| {
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                visual.executor().advance_clock(Duration::from_millis(65));
                visual.run_until_parked();
                if visual.update(|_, cx| predicate(model.read(cx))) {
                    break;
                }
                assert!(Instant::now() < until, "timed out waiting for: {label}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };

    visual.simulate_resize(size(px(1120.), px(820.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.disconnect(window, cx);
            this.profile.preferences.page_animations = false;
            this.profile
                .pins
                .insert(addr.clone(), server.fingerprint.clone());
            set(&this.fields.address, &addr, window, cx);
            set(&this.fields.name, "Owner", window, cx);
            this.connect_fields(window, cx);
            cx.notify();
        });
    });

    wait_until(&mut *visual, "initial online", &|w| w.snapshot.is_some());

    // Claim owner and set server password through the server settings helpers.
    visual.update(|_, cx| {
        model.update(cx, |this, cx| {
            this.open_server_settings(cx);
            assert!(this.claim_owner_token(owner_token.clone()));
            cx.notify();
        });
    });
    wait_until(&mut *visual, "owner role", &|w| {
        w.me().is_some_and(|me| me.role == Role::Owner)
    });

    visual.update(|_, cx| {
        model.update(cx, |this, cx| {
            assert_eq!(this.snapshot.as_ref().unwrap().max_sessions, 64);
            this.save_max_sessions("2147483648");
            assert_eq!(this.snapshot.as_ref().unwrap().max_sessions, 64);
            this.save_max_sessions("2147483647");
            cx.notify();
        });
    });
    wait_until(&mut *visual, "owner session limit", &|w| {
        w.snapshot
            .as_ref()
            .is_some_and(|s| s.max_sessions == 2_147_483_647)
    });

    visual.update(|_, cx| {
        model.update(cx, |this, cx| {
            assert!(this.save_server_password_value(false, "alpha-pass-1".into()));
            cx.notify();
        });
    });
    wait_until(&mut *visual, "server password enabled & synced", &|w| {
        w.snapshot
            .as_ref()
            .is_some_and(|state| state.password_required)
            && w.saved_password(&addr) == Some("alpha-pass-1")
    });

    // Saved password must be encrypted in server_passwords.dat and never in profile.json.
    let store = ProfileStore::open(dir.path().to_owned()).unwrap();
    assert_eq!(
        store
            .server_passwords()
            .unwrap()
            .get(&addr)
            .map(String::as_str),
        Some("alpha-pass-1")
    );
    let profile_json = std::fs::read_to_string(dir.path().join("profile.json")).unwrap();
    assert!(!profile_json.contains("alpha-pass-1"));

    // Bookmark the server, disconnect, and verify Connection Screen auto-fills the saved password.
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.bookmark(window, cx);
            this.disconnect(window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("clear-connect-saved-password").visible());
        assert!(
            model
                .read(cx)
                .fields
                .connect_password
                .read(cx)
                .value()
                .is_empty()
        );
        window.click("connect", cx);
    });
    wait_until(
        &mut *visual,
        "auto-fill connect from connection screen",
        &|w| w.snapshot.is_some(),
    );

    // Disconnect and verify double-clicking the left-rail bookmark auto-fills too.
    visual.update(|window, cx| {
        model.update(cx, |this, cx| this.disconnect(window, cx));
        window.render_frame(cx);
        window.click(("rail-bookmark", 0usize), cx);
        assert!(window.find("clear-preview-saved-password").visible());
        window.double_click(("rail-bookmark", 0usize), cx);
    });
    wait_until(
        &mut *visual,
        "auto-fill connect from rail double-click",
        &|w| w.snapshot.is_some(),
    );

    // Manage saved passwords in Settings -> Connections and disable auto-save.
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.open_settings(SettingsPage::Connections);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(model.read(cx).profile.preferences.save_server_passwords);
        window.click("save-server-passwords", cx);
        assert!(!model.read(cx).profile.preferences.save_server_passwords);

        window.click("toggle-saved-passwords", cx);
        assert!(window.find(("remove-saved-password", 0usize)).visible());
        // Clear all via two-step confirm.
        window.click("clear-all-saved-passwords", cx);
        assert!(model.read(cx).has_saved_password(&addr));
        window.click("clear-all-saved-passwords", cx);
        assert!(!model.read(cx).has_saved_password(&addr));
    });

    // Reconnect manually with auto-save OFF -> should NOT auto-save, then use one-click Remember in Current Server.
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.disconnect(window, cx);
            set(&this.fields.address, &addr, window, cx);
            set(&this.fields.connect_password, "alpha-pass-1", window, cx);
            this.connect_fields(window, cx);
            cx.notify();
        });
    });
    wait_until(&mut *visual, "manual connect with auto-save off", &|w| {
        w.snapshot.is_some()
    });
    visual.update(|_, cx| {
        assert!(!model.read(cx).has_saved_password(&addr));
        model.update(cx, |this, cx| {
            this.open_server_settings(cx);
            cx.notify();
        });
    });
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        assert!(w.find("remember-current-server-password").visible());
        w.click("remember-current-server-password", cx);
        assert_eq!(model.read(cx).saved_password(&addr), Some("alpha-pass-1"));

        // Forget local saved password with two-step confirmation.
        w.click("forget-current-server-password", cx);
        assert!(model.read(cx).has_saved_password(&addr));
        w.click("forget-current-server-password", cx);
        assert!(!model.read(cx).has_saved_password(&addr));
        w.click(("srv-nav", 3usize), cx);
        w.render_frame(cx);
        w.click("voice-service", cx);
        w.click("invite-only", cx);
        w.render_frame(cx);
        assert!(!model.read(cx).snapshot.as_ref().unwrap().access.invite_only);
        w.click("invite-only", cx);
    });
    wait_until(&mut *visual, "live access settings", &|w| {
        w.snapshot
            .as_ref()
            .is_some_and(|s| !s.access.voice_enabled && s.access.invite_only)
    });
    visual.update(|_, cx| {
        model.update(cx, |ws, cx| {
            ws.invite_request = ws.queue_request(
                pigeon_protocol::Command::CreateInvites {
                    count: 3,
                    valid_minutes: 60,
                },
                Some(crate::workspace::FollowUp::Generic),
            );
            cx.notify();
        })
    });
    wait_until(&mut *visual, "private invite batch", &|w| {
        w.invite_batch
            .as_ref()
            .is_some_and(|(codes, _)| codes.len() == 3)
    });
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        w.render_frame(cx);
        assert!(w.try_find("invite-export").is_some());
        assert!(w.try_find("invite-create").is_some());
        assert!(w.try_find(("copy-code", 2usize)).is_some());
    });

    // Set and clear password from Bookmark Editor, then test stale-password auto-invalidation.
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.disconnect(window, cx);
            this.set_save_server_passwords(true);
            this.open_settings(SettingsPage::Connections);
            cx.notify();
        });
        window.render_frame(cx);
        window.click(("edit-bookmark", 0usize), cx);
        model.update(cx, |this, cx| {
            set(
                &this.settings.bookmark_password,
                "stale-wrong-pass",
                window,
                cx,
            );
            cx.notify();
        });
        window.click("save-bookmark", cx);
        assert_eq!(
            model.read(cx).saved_password(&addr),
            Some("stale-wrong-pass")
        );

        // Re-open bookmark editor to verify clear/keep password controls work.
        window.click(("edit-bookmark", 0usize), cx);
        assert!(window.find("bookmark-clear-password").visible());
        window.click("bookmark-clear-password", cx);
        assert!(window.find("bookmark-keep-password").visible());
        window.click("bookmark-keep-password", cx);
        window.click("save-bookmark", cx);
        assert_eq!(
            model.read(cx).saved_password(&addr),
            Some("stale-wrong-pass")
        );

        // Connect with the stale saved password -> server rejects and client auto-clears it.
        window.click(("use-bookmark", 0usize), cx);
    });
    wait_until(
        &mut *visual,
        "stale saved password rejected & cleared",
        &|w| {
            matches!(&w.connection, Connection::Failed(reason) if reason == "服务器密码不正确")
                && !w.has_saved_password(&addr)
        },
    );

    visual.update(|window, cx| {
        assert!(
            model
                .read(cx)
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("自动清除"))
        );
        // Typing the valid password now succeeds and auto-saves it again.
        model.update(cx, |this, cx| {
            set(&this.fields.preview_password, "alpha-pass-1", window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("preview-connect", cx);
    });
    wait_until(&mut *visual, "re-auto-save valid password", &|w| {
        w.snapshot.is_some() && w.saved_password(&addr) == Some("alpha-pass-1")
    });

    // Narrow window layout check on Settings -> Connections.
    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.open_settings(SettingsPage::Connections);
            cx.notify();
        });
        window.render_frame(cx);
        for id in [
            "save-server-passwords",
            "clear-all-saved-passwords",
            "toggle-saved-passwords",
        ] {
            assert!(window.find(id).bounds().right() <= window.viewport_size().width);
        }
        model.update(cx, |this, cx| this.disconnect(window, cx));
    });

    rt.block_on(server.shutdown());
    serve.abort();
}
#[gpui_kit::test]
fn text_view_directs_emoji_and_language_do_not_interrupt_voice(cx: &mut TestAppContext) {
    use pigeon_client::Language;
    use pigeon_protocol::{Message, ServerFrame, TextState};
    let (model, visual, temp, _rt) = client(cx);
    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|w, cx| {
        let unread = TextState {
            channel: 3,
            oldest: 1,
            latest: 1,
            unread: 1,
        };
        model.update(cx, |this, cx| {
            let mut state = this.snapshot.clone().unwrap();
            let mut room = state.channels[1].clone();
            room.channel.text_only = true;
            room.channel.id = 3;
            room.channel.name = "测试频道".into();
            state.channels.push(room);
            state.unread.push(unread);
            this.control(ServerFrame::Snapshot { state });
            assert!(!this.messages.contains_key(&3));
            this.set_compose("voice draft", w, cx);
            cx.notify();
        });
        w.render_frame(cx);
        w.click(("room", 3usize), cx);
        model.update(cx, |this, cx| {
            assert_eq!(this.text_room(), Some(3));
            let message = Message {
                id: 1,
                channel: 3,
                client_id: uuid::Uuid::new_v4(),
                sender: "remote".into(),
                name: "Remote".into(),
                text: "hello".into(),
                sent_at: 1,
                recalled: false,
                recalled_by_admin: false,
                state: Default::default(),
                reply: None,
            };
            this.control(ServerFrame::History {
                channel: 3,
                before: None,
                messages: vec![message],
                more: false,
            });
            assert_eq!(this.messages[&3].len(), 1);
            assert_eq!(this.current_room(), Some(1));
            cx.notify();
        });
        w.render_frame(cx);
        w.click("emoji-picker", cx);
        w.click(("emoji", 0usize), cx);
        assert_eq!(
            model.read(cx).fields.compose.read(cx).value().as_str(),
            "😀"
        );
        w.press("shift-enter", cx);
        assert!(
            model
                .read(cx)
                .fields
                .compose
                .read(cx)
                .value()
                .contains('\n')
        );
        w.click("dock-directs", cx);
        w.click(("start-direct", 0usize), cx);
        assert_eq!(model.read(cx).private_active.as_deref(), Some("remote"));
        model.update(cx, |this, cx| {
            this.set_compose("中文 draft", w, cx);
            this.open_settings(SettingsPage::Appearance);
            cx.notify();
        });
        w.render_frame(cx);
        w.click(("language", 1usize), cx);
        assert_eq!(crate::i18n::tr("消息中心"), "Notifications");
        assert_eq!(
            crate::i18n::system("图片超过上限 8 MiB"),
            "Image exceeds 8 MiB limit"
        );
        assert_eq!(
            ProfileStore::open(temp.path().to_owned())
                .unwrap()
                .profile()
                .unwrap()
                .preferences
                .language,
            Language::English
        );
        w.click(("language", 2usize), cx);
        assert_eq!(crate::i18n::tr("消息中心"), "消息中心");
        w.click("settings-back", cx);
        assert_eq!(
            model.read(cx).fields.compose.read(cx).value().as_str(),
            "中文 draft"
        );
        w.click(("room", 1usize), cx);
        assert_eq!(
            model.read(cx).fields.compose.read(cx).value().as_str(),
            "voice draft"
        );
        assert_eq!(model.read(cx).snapshot.as_ref().unwrap().epoch, 1);
        model.update(cx, |this, cx| {
            for i in 0..110 {
                this.center.push(format!("Notice {i}"));
            }
            assert_eq!(this.center.unread, 100);
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.try_find("clear-notice").is_none());
        w.click("dock-center", cx);
        assert_eq!(model.read(cx).center.unread, 0);
        w.click("clear-center", cx);
        w.click("center-back", cx);
        assert_eq!(model.read(cx).current_room(), Some(1));
    });
}

#[gpui_kit::test]
fn rail_badges_render_as_top_right_corner_badges(cx: &mut TestAppContext) {
    let (model, visual, _temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(690.)));
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("dock-center-badge").is_none());
        assert!(window.try_find("dock-directs-badge").is_none());

        model.update(cx, |this, cx| {
            this.center.unread = 7;
            this.private.insert(
                "remote".into(),
                crate::workspace::PrivateChat {
                    name: "Remote".into(),
                    messages: Vec::new(),
                    unread: 120,
                },
            );
            cx.notify();
        });
        window.render_frame(cx);

        let center_btn = window.find("dock-center").bounds();
        let center_badge = window.find("dock-center-badge").bounds();
        assert!(center_badge.top() <= center_btn.top() + px(4.));
        assert!(center_badge.right() >= center_btn.right() - px(4.));
        assert!(center_badge.bottom() <= center_btn.center().y + px(2.));

        let dm_btn = window.find("dock-directs").bounds();
        let dm_badge = window.find("dock-directs-badge").bounds();
        assert!(dm_badge.top() <= dm_btn.top() + px(4.));
        assert!(dm_badge.right() >= dm_btn.right() - px(4.));
        assert!(dm_badge.bottom() <= dm_btn.center().y + px(2.));

        window.click("dock-center", cx);
        window.render_frame(cx);
        assert!(window.try_find("dock-center-badge").is_none());
    });
}

#[gpui_kit::test]
fn subwindows_open_deduplicate_and_server_settings_redesign_works(cx: &mut TestAppContext) {
    use pigeon_protocol::{ServerFrame, files::*};

    let (model, visual, _temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(720.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            let s = this.snapshot.as_mut().unwrap();
            s.members[0].role = Role::Owner;
            s.files = Some(vec!["local".into(), "remote".into()]);
            this.control(ServerFrame::from(FileEvent::Status {
                policy: Box::new(Policy {
                    enabled: true,
                    documents: true,
                    images: true,
                    store: true,
                    downloads: true,
                    ..Default::default()
                }),
                activity: Some(Box::new(pigeon_protocol::files::Activity {
                    r2: Some(Box::default()),
                    ..Default::default()
                })),
            }));
            this.bans.push(pigeon_protocol::Ban {
                id: "banned-id".into(),
                name: "BannedUser".into(),
                reason: "刷屏".into(),
            });
            cx.notify();
        });
        window.render_frame(cx);

        // Open Member, Bans, and ServerSettings in independent sub-windows.
        model.update(cx, |this, cx| {
            this.show_member("remote".into(), cx);
            this.open_bans_window(cx);
            this.open_server_settings(cx);
        });
    });
    visual.run_until_parked();
    let count_after_open = visual.update(|_, cx| {
        let ws = model.read(cx);
        assert!(ws.panel == Panel::Chat);
        assert!(ws.has_subwindow(&SubWindowKey::Member("remote".into())));
        assert!(ws.has_subwindow(&SubWindowKey::Bans));
        assert!(ws.has_subwindow(&SubWindowKey::ServerSettings));
        ws.subwindows.len()
    });
    assert_eq!(count_after_open, 3);

    // Re-opening ServerSettings deduplicates instead of creating a duplicate window.
    visual.update(|_, cx| {
        model.update(cx, |this, cx| this.open_server_settings(cx));
    });
    visual.run_until_parked();
    assert_eq!(visual.update(|_, cx| model.read(cx).subwindows.len()), 3);

    // Inspect Bans sub-window.
    with_subwindow(visual, &model, &SubWindowKey::Bans, |w, _| {
        assert!(w.find(("unban", 0usize)).visible());
    });

    // Exercise the redesigned Current Server Settings sub-window (3 sections + 6 advanced File Transfer tabs).
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        // Section 0: Overview & Access.
        assert!(w.find("save-server-password").visible());

        w.click(("srv-nav", 3usize), cx);
        w.render_frame(cx);
        assert!(w.find("transport-wss").visible());
        assert!(w.find("voice-service").visible());
        assert!(w.find("invite-only").visible());
        assert!(w.try_find("invite-create").is_some());

        // Section 1: Messaging & Channels.
        w.click(("srv-nav", 1usize), cx);
        w.render_frame(cx);
        assert!(w.find(("chat-toggle", 0usize)).visible());
        assert!(w.find("chat-input-days").visible());
        assert!(w.try_find("chat-input-out_kbps").is_some());

        // Section 2: File Transfer and owner-only R2 settings.
        w.click(("srv-nav", 2usize), cx);
        w.render_frame(cx);
        assert!(w.find("preset-direct-only").visible());
        assert!(w.find("preset-full-store").visible());
        assert!(w.find("file-sw-enabled").visible());
        assert!(w.try_find("apply-files").is_none());

        // Clicking a preset creates a draft and shows the sticky bottom Save/Discard bar.
        w.click("preset-direct-only", cx);
        w.render_frame(cx);
        assert!(w.find("apply-files").visible());
        assert!(w.find("discard-files").visible());

        // Switch through all remaining File Transfer tabs: Bandwidth, Storage, Access, Monitor.
        w.click(("file-tab", 1usize), cx);
        w.render_frame(cx);
        assert!(w.find("file-sw-protect-voice").visible());
        assert!(w.find("lim-input-uplink_kbps").visible());

        w.click(("file-tab", 2usize), cx);
        w.render_frame(cx);
        assert!(w.find("lim-input-small_mib").visible());
        assert!(w.find("lim-input-store_mib").visible());
        assert!(w.try_find("file-sw-auto-clean").is_some());

        w.click(("file-tab", 3usize), cx);
        w.render_frame(cx);
        assert!(w.find(("file-role-opt", 0usize)).visible());

        w.click(("file-tab", 4usize), cx);
        w.render_frame(cx);
        assert!(w.find("inspect-files").visible());
        assert!(w.try_find("preview-clean").is_some());
        w.click(("file-tab", 5usize), cx);
        w.render_frame(cx);
        assert!(w.try_find("r2-enabled").is_some());
        assert!(w.try_find("r2-room-limits").is_some());
        assert!(w.try_find("r2-store-limits").is_some());
        assert!(w.try_find("r2-capacity").is_some());
        assert!(w.try_find("r2-local").is_some());
        assert!(w.try_find("r2-save").is_some());

        // Discard draft clears the sticky bar, and Escape closes the sub-window.
        w.click("discard-files", cx);
        w.render_frame(cx);
        assert!(w.try_find("apply-files").is_none());
        w.press("escape", cx);
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        assert!(!model.read(cx).has_subwindow(&SubWindowKey::ServerSettings));
    });
}

#[gpui_kit::test]
fn fresh_server_enters_main_text_channel_without_voice_and_blocks_deleting_last_text(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::WindowExt as _;
    use pigeon_protocol::Command;
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    let (model, visual, dir, rt) = client(cx);
    let _entry = rt.enter();
    let server = Arc::new(
        pigeon_server::Server::open(
            &dir.path().join("entry-server"),
            "127.0.0.1:0".parse().unwrap(),
        )
        .unwrap(),
    );
    let owner_token = server.owner_token.clone().unwrap();
    let worker = server.clone();
    let serve = rt.spawn(async move { worker.serve().await });
    let addr = server.local_addr().unwrap().to_string();

    let wait_until =
        |visual: &mut VisualTestContext, label: &str, predicate: &dyn Fn(&Workspace) -> bool| {
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                visual.executor().advance_clock(Duration::from_millis(65));
                visual.run_until_parked();
                if visual.update(|_, cx| predicate(model.read(cx))) {
                    break;
                }
                assert!(Instant::now() < until, "timed out waiting for: {label}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };

    visual.simulate_resize(size(px(1120.), px(720.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.disconnect(window, cx);
            this.profile.preferences.page_animations = false;
            this.profile
                .pins
                .insert(addr.clone(), server.fingerprint.clone());
            set(&this.fields.address, &addr, window, cx);
            set(&this.fields.name, "EntryUser", window, cx);
            this.connect_fields(window, cx);
            cx.notify();
        });
    });

    wait_until(&mut *visual, "online and main text ready", &|w| {
        w.snapshot.is_some() && w.text_ready == Some(DEFAULT_TEXT)
    });

    visual.update(|window, cx| {
        window.render_frame(cx);
        let ws = model.read(cx);
        assert_eq!(ws.current_room(), None);
        assert_eq!(ws.selected, Some(DEFAULT_TEXT));
        assert!(window.try_find("current-voice-room").is_none());
        assert!(window.try_find("voice-disconnect").is_none());
        assert!(ws.would_delete_last_text_channel(DEFAULT_TEXT));
        assert!(!ws.would_delete_last_text_channel(DEFAULT_VOICE));
    });

    // Claim owner and verify deleting the last text channel is rejected in UI.
    visual.update(|_, cx| {
        model.update(cx, |this, _| {
            assert!(this.claim_owner_token(owner_token.clone()));
        });
    });
    wait_until(&mut *visual, "owner role", &|w| {
        w.me().is_some_and(|m| m.role == Role::Owner)
    });

    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.confirm_channel_delete(DEFAULT_TEXT, window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert!(
            model
                .read(cx)
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("最后一个文字频道"))
        );

        // Join voice channel on demand.
        model.update(cx, |this, _| {
            this.request(
                Command::Join {
                    channel: DEFAULT_VOICE,
                },
                None,
            );
        });
    });
    wait_until(&mut *visual, "joined default voice", &|w| {
        w.current_room() == Some(DEFAULT_VOICE)
    });

    // A second real QUIC client joins the call, then exits without sending LeaveVoice.
    use pigeon_client::{
        Link, LinkEvent,
        transfer::{Progress, describe},
    };
    use pigeon_protocol::{ServerFrame, files::*};
    let identity = Identity::generate().unwrap();
    let peer = identity.fingerprint();
    let mut guest = Link::start(
        rt.handle(),
        addr.clone(),
        "Guest".into(),
        identity,
        Some(server.fingerprint.clone()),
        false,
        Default::default(),
    );
    let control = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(6), async {
            loop {
                if let LinkEvent::Files(control) = guest.events.recv().await.unwrap() {
                    break control;
                }
            }
        })
        .await
        .unwrap()
    });
    assert!(guest.request(
        uuid::Uuid::new_v4(),
        Command::Join {
            channel: DEFAULT_VOICE
        }
    ));
    wait_until(&mut *visual, "guest in call", &|w| {
        w.snapshot.as_ref().is_some_and(|s| {
            s.members
                .iter()
                .filter(|m| m.room == Some(DEFAULT_VOICE))
                .count()
                == 2
        })
    });
    visual.update(|_, cx| {
        model.update(cx, |this, _| {
            this.request(
                Command::SaveChannel {
                    channel: None,
                    parent: None,
                    password: None,
                    name: "Operations".into(),
                    topic: String::new(),
                    capacity: 0,
                    access: Access::default(),
                    lifetime: None,
                    description: None,
                    category: None,
                    text_only: Some(false),
                    voice_kbps: None,
                },
                None,
            );
        });
    });
    wait_until(&mut *visual, "second voice channel", &|w| {
        w.snapshot
            .as_ref()
            .unwrap()
            .channels
            .iter()
            .any(|v| v.channel.name == "Operations")
    });
    let ops = visual.update(|_, cx| {
        model
            .read(cx)
            .snapshot
            .as_ref()
            .unwrap()
            .channels
            .iter()
            .find(|v| v.channel.name == "Operations")
            .unwrap()
            .channel
            .id
    });
    // Recreate the timeout card, then exercise both relay approvals and a real
    // 162 KiB transfer. The TCP rejection path is covered by network::blocked_direct.
    visual.update(|_, cx| {
        model.update(cx, |this, _| {
            this.request(
                FileRequest::Configure {
                    policy: Box::new(Policy {
                        enabled: true,
                        relay: true,
                        documents: true,
                        ..Default::default()
                    }),
                    finish_existing: false,
                }
                .into(),
                None,
            );
        })
    });
    wait_until(visual, "relay enabled", &|ws| {
        ws.files.policy.as_ref().is_some_and(|p| p.relay)
    });
    let src = dir.path().join("retry.txt");
    let dest = dir.path().join("saved.txt");
    std::fs::write(&src, vec![42_u8; 162 * 1024]).unwrap();
    let file = rt
        .block_on(describe(
            &src,
            Target::User(peer.clone()),
            Route::Direct,
            "caption".into(),
        ))
        .unwrap();
    let id = file.id;
    let ticket = uuid::Uuid::new_v4();
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            this.open_direct(peer, w, cx);
            let me = this.me().unwrap().clone();
            this.files.sources.insert(id, src.clone());
            this.file_event(FileEvent::Published(Card {
                file,
                sender: me.id,
                author: me.name,
                created: 1,
                expires: i64::MAX,
                unavailable: None,
            }));
            this.file_event(FileEvent::Queued { id, ticket });
            let mut p = Progress {
                id,
                ticket,
                bytes: 0,
                speed: 0,
                error: None,
                saved: false,
            };
            this.file_progress(p.clone());
            p.error = Some("直连超时".into());
            this.file_progress(p);
            this.file_event(FileEvent::State {
                id,
                ticket,
                text: "已取消".into(),
                ended: true,
                success: false,
            });
            assert_eq!(this.files.states[&id], "直连超时");
            cx.notify();
        });
        w.render_frame(cx);
        w.click(("retry-relay", 0usize), cx);
        w.render_frame(cx);
        assert!(w.find(("cancel-relay", 0usize)).visible());
        assert_eq!(model.read(cx).files.cards.len(), 1);
        w.click(("retry-relay", 0usize), cx);
    });
    let offered = rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let LinkEvent::Control(ServerFrame::Files { event }) =
                    guest.events.recv().await.unwrap()
                    && let FileEvent::Published(card) = *event
                {
                    break card;
                }
            }
        })
        .await
        .unwrap()
    });
    assert_ne!(offered.file.id, id);
    assert_eq!(offered.file.caption, "caption");
    assert_eq!(offered.file.route, Route::Relay);
    assert!(!dest.exists());
    control.receive(&offered, dest.clone()).unwrap();
    wait_until(visual, "relay saved", &|ws| {
        dest.exists()
            && ws
                .files
                .states
                .get(&offered.file.id)
                .is_some_and(|s| s == "已完成")
    });
    assert_eq!(std::fs::read(&src).unwrap(), std::fs::read(&dest).unwrap());
    drop(control);
    drop(guest);
    wait_until(&mut *visual, "guest removed", &|w| {
        w.snapshot.as_ref().unwrap().members.len() == 1
    });
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.profile.preferences.voice_mode = pigeon_client::VoiceMode::Continuous;
            this.mic_muted = false;
            this.deafened = false;
            cx.notify();
        });
        window.render_frame(cx);
        window.click(("room", ops as usize), cx);
        window.render_frame(cx);
        assert_eq!(model.read(cx).current_room(), Some(DEFAULT_VOICE));
        window.click("mute-before-join", cx);
        assert!(model.read(cx).mic_muted);
        window.render_frame(cx);
        window.click("join-room", cx);
        assert!(model.read(cx).voice_change_pending());
    });
    wait_until(&mut *visual, "switch directly via details", &|w| {
        w.current_room() == Some(ops) && !w.voice_change_pending()
    });
    visual.update(|window, cx| {
        assert!(model.read(cx).join_error.is_none());
        window.render_frame(cx);
        window.click(("room", DEFAULT_TEXT as usize), cx);
    });
    wait_until(&mut *visual, "text reopened after peer quit", &|w| {
        w.text_ready == Some(DEFAULT_TEXT) && w.text_loading.is_none()
    });
    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.find("current-voice-room").visible());
        assert!(window.find("voice-disconnect").visible());
        // Clicking voice-disconnect leaves voice WITHOUT disconnecting from server.
        window.click("voice-disconnect", cx);
    });
    wait_until(&mut *visual, "left voice while staying online", &|w| {
        w.snapshot.is_some() && w.current_room().is_none()
    });

    visual.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("current-voice-room").is_none());
        // Exercise the real send path before the loopback server can settle
        // the optimistic rows, then verify the confirmed feed below.
        model.update(cx, |this, cx| {
            this.profile.preferences.page_animations = true;
            cx.notify();
        });
        let scroll = model.read(cx).scroll.clone();
        let initial = scroll.offset().y;
        for suffix in ["first", "second"] {
            model.update(cx, |this, cx| {
                this.set_compose(&format!("{} {suffix}", "motion ".repeat(230)), window, cx);
                cx.notify();
            });
            window.render_frame(cx);
            window.click("send", cx);
            window.render_frame(cx);
        }
        assert_eq!(model.read(cx).pending.len(), 2);
        assert_eq!(scroll.offset().y, initial);
        assert!(scroll.max_offset().y > px(40.));
        motion_frame(window, cx, 38);
        assert!(scroll.offset().y < initial && scroll.offset().y > -scroll.max_offset().y);
    });
    wait_until(visual, "text receipts", &|ws| {
        ws.pending.is_empty()
            && ws
                .messages
                .get(&DEFAULT_TEXT)
                .is_some_and(|log| log.len() >= 2)
    });
    visual.update(|window, cx| {
        window.render_frame(cx);
        motion_frame(window, cx, 550);
        let ws = model.read(cx);
        assert_eq!(ws.scroll.offset().y, -ws.scroll.max_offset().y);
        assert_eq!(ws.new_below, 0);
        model.update(cx, |this, cx| this.disconnect(window, cx));
    });

    rt.block_on(server.shutdown());
    serve.abort();
}

#[gpui_kit::test]
fn channel_drag_drop_places_before_into_after_and_root_end(cx: &mut TestAppContext) {
    use crate::community::ChannelDropZone;
    use pigeon_protocol::Command;
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    let (model, visual, dir, rt) = client(cx);
    let _entry = rt.enter();
    let server = Arc::new(
        pigeon_server::Server::open(
            &dir.path().join("dnd-server"),
            "127.0.0.1:0".parse().unwrap(),
        )
        .unwrap(),
    );
    let owner_token = server.owner_token.clone().unwrap();
    let worker = server.clone();
    let serve = rt.spawn(async move { worker.serve().await });
    let addr = server.local_addr().unwrap().to_string();

    let wait_until =
        |visual: &mut VisualTestContext, label: &str, predicate: &dyn Fn(&Workspace) -> bool| {
            let until = Instant::now() + Duration::from_secs(10);
            loop {
                visual.executor().advance_clock(Duration::from_millis(65));
                visual.run_until_parked();
                if visual.update(|_, cx| predicate(model.read(cx))) {
                    break;
                }
                assert!(Instant::now() < until, "timed out waiting for: {label}");
                std::thread::sleep(Duration::from_millis(10));
            }
        };

    visual.simulate_resize(size(px(1120.), px(720.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.disconnect(window, cx);
            this.profile.preferences.page_animations = false;
            this.profile
                .pins
                .insert(addr.clone(), server.fingerprint.clone());
            set(&this.fields.address, &addr, window, cx);
            this.connect_fields(window, cx);
            cx.notify();
        });
    });
    wait_until(&mut *visual, "online", &|w| w.snapshot.is_some());

    visual.update(|_, cx| {
        model.update(cx, |this, _| {
            assert!(this.claim_owner_token(owner_token.clone()));
        });
    });
    wait_until(&mut *visual, "owner role", &|w| {
        w.me().is_some_and(|m| m.role == Role::Owner)
    });

    // Create a category (3) and two voice rooms (4, 5).
    visual.update(|_, cx| {
        model.update(cx, |this, _| {
            this.request(
                Command::SaveChannel {
                    channel: None,
                    password: None,
                    parent: None,
                    name: "分组".into(),
                    topic: String::new(),
                    capacity: 0,
                    access: Access::default(),
                    lifetime: None,
                    description: None,
                    category: Some(true),
                    text_only: None,
                    voice_kbps: None,
                },
                None,
            );
            for name in ["语音A", "语音B"] {
                this.request(
                    Command::SaveChannel {
                        channel: None,
                        password: None,
                        parent: None,
                        name: name.into(),
                        topic: String::new(),
                        capacity: 0,
                        access: Access::default(),
                        lifetime: None,
                        description: None,
                        category: None,
                        text_only: None,
                        voice_kbps: None,
                    },
                    None,
                );
            }
        });
    });
    wait_until(&mut *visual, "3 new channels created", &|w| {
        w.snapshot.as_ref().is_some_and(|s| s.channels.len() == 5)
    });

    let (cat, a, b) = visual.update(|_, cx| {
        let s = model.read(cx).snapshot.as_ref().unwrap();
        let find = |n: &str| {
            s.channels
                .iter()
                .find(|v| v.channel.name == n)
                .unwrap()
                .channel
                .id
        };
        (find("分组"), find("语音A"), find("语音B"))
    });

    // 1. Nest A into cat.
    visual.update(|_, cx| {
        model.update(cx, |this, _| {
            this.drop_room_at(a, ChannelDropZone::Into(cat));
        });
    });
    wait_until(&mut *visual, "A nested into cat", &|w| {
        w.channel(a).is_some_and(|v| v.channel.parent == Some(cat))
    });

    // 2. Place B directly Before A (inherits parent = Some(cat) and sits before A).
    visual.update(|_, cx| {
        model.update(cx, |this, _| {
            this.drop_room_at(b, ChannelDropZone::Before(a));
        });
    });
    wait_until(&mut *visual, "B before A under cat", &|w| {
        let kids: Vec<_> = w
            .snapshot
            .as_ref()
            .unwrap()
            .channels
            .iter()
            .filter(|v| v.channel.parent == Some(cat))
            .map(|v| v.channel.id)
            .collect();
        kids == vec![b, a]
    });

    // 3. Reorder B After A under cat -> [a, b].
    visual.update(|_, cx| {
        model.update(cx, |this, _| {
            this.drop_room_at(b, ChannelDropZone::After(a));
        });
    });
    wait_until(&mut *visual, "B after A under cat", &|w| {
        let kids: Vec<_> = w
            .snapshot
            .as_ref()
            .unwrap()
            .channels
            .iter()
            .filter(|v| v.channel.parent == Some(cat))
            .map(|v| v.channel.id)
            .collect();
        kids == vec![a, b]
    });

    // 4. Outdent A to RootEnd -> parent becomes None and A is last root channel.
    visual.update(|_, cx| {
        model.update(cx, |this, _| {
            this.drop_room_at(a, ChannelDropZone::RootEnd);
        });
    });
    wait_until(&mut *visual, "A outdented to root end", &|w| {
        let roots: Vec<_> = w
            .snapshot
            .as_ref()
            .unwrap()
            .channels
            .iter()
            .filter(|v| v.channel.parent.is_none())
            .map(|v| v.channel.id)
            .collect();
        roots.last() == Some(&a) && w.channel(a).is_some_and(|v| v.channel.parent.is_none())
    });

    visual.update(|window, cx| model.update(cx, |this, cx| this.disconnect(window, cx)));
    rt.block_on(server.shutdown());
    serve.abort();
}

#[gpui_kit::test]
fn english_narrow_sidebar_and_accessible_chat(cx: &mut TestAppContext) {
    use pigeon_client::Language;
    use pigeon_protocol::{Letter, Message, TextState};
    let (model, visual, _temp, _rt) = client(cx);
    visual.simulate_resize(size(px(1120.), px(690.)));
    visual.simulate_accessibility_activation();
    visual.update(|_, cx| {
        model.update(cx, |this, cx| {
            this.profile.preferences.sidebar_width = 218;
            this.profile.preferences.page_animations = false;
            this.profile.preferences.language = Language::English;
            crate::i18n::apply(Language::English);
            let state = this.snapshot.as_mut().unwrap();
            state.server = "PigeonChat 社区".into();
            state.channels[0].channel.name = "大厅".into();
            state.channels[1].channel.text_only = true;
            state.tools.as_mut().unwrap().mail_days = 7;
            state.unread.push(TextState {
                channel: 2,
                unread: 7,
                oldest: 1,
                latest: 7,
            });
            this.letters.push(Letter {
                id: 1,
                sender: "remote".into(),
                name: "Remote".into(),
                text: "Mail".into(),
                read: false,
                sent_at: 1,
            });
            this.messages.entry(1).or_default().insert(
                1,
                Message {
                    id: 1,
                    channel: 1,
                    client_id: uuid::Uuid::new_v4(),
                    sender: "remote".into(),
                    name: "Remote".into(),
                    text: "Accessible chat message".into(),
                    sent_at: 1,
                    recalled: false,
                    recalled_by_admin: false,
                    state: Default::default(),
                    reply: None,
                },
            );
            cx.notify();
        });
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        w.render_frame(cx);
        let tree = w.debug_a11y_tree_json().expect("accessibility tree");
        crate::i18n::apply(Language::SimplifiedChinese);
        for name in [
            "PigeonChat 社区, 2 online, 2 channels",
            "Direct messages, 1 unread",
            "Collapse 大厅",
            "Voice channel · 大厅",
            "Text channel · Room · 7 unread",
            "Remote ·",
            "Accessible chat message",
            "Whisper",
        ] {
            assert!(tree.contains(name), "missing accessibility node {name}");
        }
        let header = w.find("server-heading").bounds();
        for id in ["bulletin-button", "voice-list-button", "contacts-button"] {
            let bounds = w.find(id).bounds();
            assert!(
                bounds.left() >= header.left() && bounds.right() <= header.right(),
                "{id} outside sidebar"
            );
        }
    });
}

#[gpui_kit::test]
fn long_bulletin_keeps_actions_in_view_and_validation_local(cx: &mut TestAppContext) {
    let (model, visual, _temp, _rt) = client(cx);
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            let state = this.snapshot.as_mut().unwrap();
            state.members[0].role = Role::Owner;
            state.tools.as_mut().unwrap().announcement = "原".repeat(512);
            cx.notify();
        });
        w.render_frame(cx);
        w.click("bulletin-button", cx);
    });
    with_subwindow(visual, &model, &SubWindowKey::Bulletin, |w, cx| {
        let root = w.root::<gpui_kit::base::Root>().flatten().unwrap();
        let sub = root
            .read(cx)
            .view()
            .clone()
            .downcast::<crate::subwindows::SubWindow>()
            .ok()
            .unwrap();
        let input = sub.read(cx).inputs.announcement.clone().unwrap();
        let before = model.read(cx).center.unread;
        for (text, invalid) in [
            ("新".repeat(513), true),
            ("🙂".repeat(512), false),
            ("x\u{7}y".to_owned(), true),
        ] {
            input.update(cx, |ta, cx| ta.set_value(text, w, cx));
            sub.update(cx, |_, cx| cx.notify());
            w.render_frame(cx);
            for button in ["publish", "reload-announcement"] {
                let action = w.find(button);
                assert!(action.visible());
                assert!(action.bounds().bottom() <= w.viewport_size().height);
            }
            assert_eq!(w.find("publish").disabled().unwrap_or_default(), invalid);
            if invalid {
                w.click("publish", cx);
            }
            assert_eq!(model.read(cx).center.unread, before);
        }
        w.click("reload-announcement", cx);
        assert_eq!(input.read(cx).value().as_str(), "原".repeat(512));
    });
}

// Use a separate runtime so the server can stop processing packets without
// closing QUIC or sending a disconnect. The client and UI keep running.
#[gpui_kit::test]
fn sync_failure_watchdog_clears_stale_presence_and_reopens_history(cx: &mut TestAppContext) {
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };
    let (model, visual, temp, _client_rt) = client(cx);
    let server_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let server = server_rt.block_on(async {
        let server = Arc::new(
            pigeon_server::Server::open(&temp.path().join("stall"), "127.0.0.1:0".parse().unwrap())
                .unwrap(),
        );
        let worker = server.clone();
        tokio::spawn(async move { worker.serve().await });
        server
    });
    let addr = server.local_addr().unwrap().to_string();
    let wait_for =
        |visual: &mut VisualTestContext, serve: bool, check: &dyn Fn(&Workspace) -> bool| {
            let until = Instant::now() + Duration::from_secs(16);
            loop {
                if serve {
                    server_rt.block_on(async {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    });
                } else {
                    std::thread::sleep(Duration::from_millis(65));
                }
                visual.executor().advance_clock(Duration::from_millis(70));
                visual.run_until_parked();
                if visual.update(|_, cx| check(model.read(cx))) {
                    break;
                }
                assert!(
                    Instant::now() < until,
                    "timed out waiting for client, server running = {serve}"
                );
            }
        };
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            this.disconnect(w, cx);
            this.set_auto_reconnect(true);
            this.profile.preferences.page_animations = false;
            this.profile
                .pins
                .insert(addr.clone(), server.fingerprint.clone());
            set(&this.fields.address, &addr, w, cx);
            set(&this.fields.name, "Recover", w, cx);
            this.connect_fields(w, cx);
            cx.notify();
        });
    });
    let synced = |ws: &Workspace| {
        ws.text_ready == Some(DEFAULT_TEXT) && ws.text_loading.is_none() && ws.network.is_some()
    };
    wait_for(visual, true, &synced);
    // Model a server rejecting the first history page, then use the actual retry button.
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            this.change_text(this.text_room());
            let id = this.text_loading.unwrap().1;
            this.control(pigeon_protocol::ServerFrame::Result {
                id,
                error: Some("History unavailable".into()),
            });
            assert!(this.text_loading.is_none());
            assert_eq!(this.text_error.as_deref(), Some("History unavailable"));
            cx.notify();
        });
        w.render_frame(cx);
        w.click("retry-text", cx);
        assert!(model.read(cx).text_error.is_none());
        assert!(model.read(cx).text_loading.is_some());
    });
    wait_for(
        visual,
        false,
        &|ws| matches!(&ws.connection,Connection::Retry(reason) if reason.contains("控制请求超时")),
    );
    visual.update(|_, cx| {
        let ws = model.read(cx);
        assert!(ws.snapshot.is_none() && ws.network.is_none() && ws.text_loading.is_none());
    });
    wait_for(visual, true, &synced);
    visual.update(|w, cx| {
        assert_eq!(model.read(cx).snapshot.as_ref().unwrap().members.len(), 1);
        model.update(cx, |this, cx| this.disconnect(w, cx));
    });
    server_rt.block_on(server.shutdown());
}

#[gpui_kit::test]
fn offline_member_opens_direct_and_media_limits_are_editable(cx: &mut TestAppContext) {
    let (model, visual, _tmp, _rt) = client(cx);
    visual.simulate_resize(size(px(1200.), px(810.)));
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            let snapshot = this.snapshot.as_mut().unwrap();
            snapshot.members[0].role = Role::Owner;
            snapshot.chat.mail = true;
            snapshot.channels[1].channel.text_only = true;
            let tools = snapshot.tools.as_mut().unwrap();
            tools.mail_days = 7;
            tools.channel_media = true;
            tools.offline.push(pigeon_protocol::OfflineMember {
                id: "recipient".into(),
                name: "Recipient".into(),
                last_seen: None,
                role: Role::Guest,
                server_muted: false,
            });
            this.selected = Some(2);
            this.text_ready = Some(2);
            this.files.policy = Some(Default::default());
            cx.notify();
        });
        w.render_frame(cx);
        w.click("offline-recipient", cx);
        w.render_frame(cx);
        assert_eq!(model.read(cx).private_active.as_deref(), Some("recipient"));
        assert_eq!(model.read(cx).private["recipient"].name, "Recipient");
        assert!(model.read(cx).can_message_peer("recipient"));
    });
    visual.update(|_, cx| model.update(cx, |this, cx| this.open_server_settings(cx)));
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        w.click(("srv-nav", 2usize), cx);
        w.render_frame(cx);
        w.click("room-images", cx);
        w.render_frame(cx);
        w.click("lim-input-room.image_mib", cx);
        w.press("secondary-a", cx);
        w.input("12", cx);
        w.render_frame(cx);
    });
    visual.update(|_, cx| {
        let policy = model.read(cx).files.edit.as_ref().unwrap();
        assert!(policy.enabled && policy.channel && !policy.private);
        let rules = policy.channel_media.unwrap();
        assert!(rules.images && !rules.videos && !rules.files);
        assert_eq!(rules.image_mib, 12);
    });
}

#[gpui_kit::test]
fn media_history_reaches_older_cached_pages_without_another_download(cx: &mut TestAppContext) {
    use pigeon_protocol::files::*;
    let (model, visual, _dir, _rt) = client(cx);
    visual.update(|_, cx| {
        model.update(cx, |ws, _| {
            ws.snapshot.as_mut().unwrap().channels[1].channel.text_only = true;
            ws.selected = Some(2);
            for page in 0..7 {
                let cards = (0..PAGE)
                    .map(|i| Card {
                        file: Offer {
                            id: uuid::Uuid::new_v4(),
                            name: "log.txt".into(),
                            target: Target::Room(2),
                            size: 1,
                            route: Route::Upload,
                            caption: String::new(),
                            sha256: "0".repeat(64),
                            width: None,
                            height: None,
                        },
                        created: (200 - page * PAGE - i) as i64,
                        expires: i64::MAX,
                        unavailable: None,
                        author: "A".into(),
                        sender: "remote".into(),
                    })
                    .collect();
                ws.file_event(FileEvent::Page {
                    request: None,
                    room: Some(2),
                    cards,
                    first: page == 0,
                    more: page != 6,
                });
            }
            assert_eq!(ws.files.chat_offset, 40);
            assert!(!ws.has_older_media());
            ws.files.chat_offset = 0;
            assert!(ws.has_older_media());
            ws.older_media();
            assert_eq!(ws.files.chat_offset, 20);
            ws.older_media();
            assert!(!ws.has_older_media());
            ws.selected = Some(1);
            ws.clear_room_cards();
            assert_eq!(ws.files.chat_offset, 0);
            assert!(ws.files.cards.is_empty());
        })
    });
}

#[gpui_kit::test]
fn cache_capacity_setting_is_persistent_and_rejects_bad_input(cx: &mut TestAppContext) {
    let (model, visual, temp, _rt) = client(cx);
    visual.simulate_resize(size(px(1270.), px(1040.)));
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.profile.preferences.page_animations = false;
            ws.open_settings(SettingsPage::Appearance);
            assert_eq!(ws.profile.preferences.cache_mib, 2048);
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("cache-apply").visible());
        for (value, expected) in [("384", 384), ("12", 384), ("0", 0)] {
            model.update(cx, |ws, cx| set(&ws.fields.cache_size, value, w, cx));
            w.click("cache-apply", cx);
            assert_eq!(model.read(cx).profile.preferences.cache_mib, expected);
            let profile = ProfileStore::open(temp.path().to_owned())
                .unwrap()
                .profile()
                .unwrap();
            assert_eq!(profile.preferences.cache_mib, expected);
        }
        w.click("cache-default", cx);
        assert_eq!(model.read(cx).profile.preferences.cache_mib, 2048);
        w.click("cache-clear", cx);
        w.click("cache-clear", cx);
        assert!(model.read(cx).confirm.is_none());
    });
}

#[gpui_kit::test]
fn cache_chat_wheel_interpolates_and_respects_reduced_motion(cx: &mut TestAppContext) {
    check_chat_wheel(cx, false);
}

#[gpui_kit::test]
fn chat_wheel_keeps_interpolating_with_an_active_accessibility_tree(cx: &mut TestAppContext) {
    check_chat_wheel(cx, true);
}

fn check_chat_wheel(cx: &mut TestAppContext, accessible: bool) {
    use gpui_kit::{ScrollDelta, ScrollEvent, point};
    let (model, visual, _dir, _rt) = client(cx);
    if accessible {
        visual.simulate_accessibility_activation();
    }
    visual.simulate_resize(size(px(1080.), px(740.)));
    let (position, scroll) = visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.snapshot.as_mut().unwrap().channels[1].channel.text_only = true;
            ws.selected = Some(2);
            ws.text_ready = Some(2);
            ws.profile.preferences.page_animations = true;
            let log = ws.messages.entry(2).or_default();
            for id in 1..=30 {
                log.insert(
                    id,
                    pigeon_protocol::Message {
                        id,
                        channel: 2,
                        client_id: uuid::Uuid::new_v4(),
                        sender: "remote".into(),
                        name: "Remote".into(),
                        text: format!("line {id}"),
                        sent_at: id,
                        recalled: false,
                        recalled_by_admin: false,
                        state: Default::default(),
                        reply: None,
                    },
                );
            }
            cx.notify();
        });
        w.render_frame(cx);
        let handle = model.read(cx).scroll.clone();
        assert_eq!(w.is_a11y_active(), accessible);
        assert!(handle.max_offset().y > px(200.));
        handle.set_offset(point(px(0.), px(-100.)));
        w.render_frame(cx);
        (w.find("message-feed").bounds().center(), handle)
    });
    let step = || ScrollEvent {
        position,
        delta: ScrollDelta::Lines(point(0., -3.)),
        ..Default::default()
    };
    visual.simulate_event(step());
    let initial = scroll.offset().y;
    assert!(
        (initial - px(-100.)).abs() < px(1.),
        "wheel jumped {initial:?}"
    );
    visual.update(|w, cx| motion_frame(w, cx, 35));
    let middle = scroll.offset().y;
    assert!(middle < initial, "no scroll {middle:?}");
    visual.update(|w, cx| {
        motion_frame(w, cx, 170);
        assert!(scroll.offset().y < middle);
        model.update(cx, |ws, cx| {
            ws.profile.preferences.page_animations = false;
            cx.notify();
        });
        w.render_frame(cx);
    });
    let previous = scroll.offset().y;
    visual.simulate_event(step());
    assert!(scroll.offset().y < previous);
}

#[gpui_kit::test]
fn sidebar_wheel_yields_to_pixel_input_mid_glide(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, point};
    let (model, visual, _dir, _rt) = client(cx);
    visual.simulate_resize(size(px(1080.), px(740.)));
    visual.simulate_accessibility_activation();
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            let channels = &mut ws.snapshot.as_mut().unwrap().channels;
            for id in 3..=35 {
                let mut room = channels[1].clone();
                room.channel.id = id;
                room.channel.position = id;
                room.channel.name = format!("Room {id}");
                channels.push(room);
            }
            cx.notify();
        });
        w.render_frame(cx);
        let row = ("room", 5usize);
        let start = w.find(row).bounds().top();
        w.scroll(row, ScrollDelta::Lines(point(0., -3.)), cx);
        assert_eq!(w.find(row).bounds().top(), start);
        motion_frame(w, cx, 35);
        let mid = w.find(row).bounds().top();
        assert!(mid < start);
        // A trackpad takes over immediately, even with a wheel frame queued.
        w.scroll(row, ScrollDelta::Pixels(point(px(0.), px(8.))), cx);
        let precise = w.find(row).bounds().top();
        assert_eq!(precise, mid + px(8.));
        motion_frame(w, cx, 220);
        assert_eq!(w.find(row).bounds().top(), precise);
    });
}

#[gpui_kit::test]
fn text_channel_discord_layout_unread_suppression_and_synced_scroll(cx: &mut TestAppContext) {
    use pigeon_protocol::{Message, ServerFrame, TextState};

    let (model, visual, _dir, _rt) = client(cx);
    visual.simulate_resize(size(px(1080.), px(720.)));
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            let state = ws.snapshot.as_mut().unwrap();
            state.channels[0].channel.text_only = true;
            state.channels[1].channel.text_only = true;
            state.room = None;
            state.unread = vec![
                TextState {
                    channel: 1,
                    oldest: 1,
                    latest: 20,
                    unread: 1, // Even if a stale unread tick arrives while reading at bottom, it must not flash.
                },
                TextState {
                    channel: 2,
                    oldest: 1,
                    latest: 5,
                    unread: 3,
                },
            ];
            ws.selected = Some(1);
            ws.text_ready = Some(1);
            ws.focused = true;
            ws.new_below = 0;
            ws.profile.preferences.page_animations = true;
            let log = ws.messages.entry(1).or_default();
            for id in 1..=20 {
                let mine = id % 2 == 0;
                log.insert(
                    id,
                    Message {
                        id,
                        channel: 1,
                        client_id: uuid::Uuid::new_v4(),
                        sender: if mine { "local" } else { "remote" }.into(),
                        name: if mine { "Local" } else { "Remote" }.into(),
                        text: format!("message {id}"),
                        sent_at: id,
                        recalled: false,
                        recalled_by_admin: false,state:Default::default(),
                        reply: None,
                    },
                );
            }
            ws.jump_to_bottom();
            cx.notify();
        });
        w.render_frame(cx);

        // Active text channel at bottom never flashes an unread badge.
        assert!(w.try_find(("room-unread", 1usize)).is_none());
        // Other channel shows a compact gray unread pill (height <= 18px).
        let other_unread = w.find(("room-unread", 2usize));
        assert!(other_unread.visible());
        assert!(
            other_unread.bounds().size.height <= px(18.),
            "expected compact unread badge, got {:?}",
            other_unread.bounds()
        );

        // Discord layout: own and peer messages share the exact same left reading edge.
        let feed = w.find("message-feed").bounds();
        let peer_msg = w.find(("channel-text", 19usize)).bounds();
        let own_msg = w.find(("channel-text", 20usize)).bounds();
        assert!(
            (own_msg.left() - peer_msg.left()).abs() <= px(2.),
            "expected shared Discord left edge: own={own_msg:?} peer={peer_msg:?}"
        );
        assert!(
            own_msg.left() < feed.center().x && peer_msg.left() < feed.center().x,
            "feed={feed:?} own={own_msg:?} peer={peer_msg:?}"
        );

        // New message at bottom smoothly eases scroll in sync with entrance animation,
        // without teleporting on frame 0 or inflating max_offset.
        let scroll = model.read(cx).scroll.clone();
        let before_max = scroll.max_offset().y;
        let before_offset = scroll.offset().y;
        assert!(before_max > px(100.));
        assert!((before_offset + before_max).abs() <= px(2.));

        model.update(cx, |ws, cx| {
            ws.control(ServerFrame::Message {
                message: Message {
                    id: 21,
                    channel: 1,
                    client_id: uuid::Uuid::new_v4(),
                    sender: "local".into(),
                    name: "Local".into(),
                    text: "newly sent animated line".into(),
                    sent_at: 21,
                    recalled: false,
                    recalled_by_admin: false,state:Default::default(),
                    reply: None,
                },
            });
            cx.notify();
        });
        w.render_frame(cx);
        let max_during = scroll.max_offset().y;
        let offset_frame0 = scroll.offset().y;
        assert!(
            max_during > before_max + px(20.),
            "new message should grow content: before={before_max:?} during={max_during:?}"
        );
        assert!(
            (offset_frame0 - before_offset).abs() <= px(2.),
            "scroll should not teleport on frame 0: before={before_offset:?} frame0={offset_frame0:?}"
        );

        cx.background_executor().advance_clock(std::time::Duration::from_millis(35));
        w.simulate_next_frame(cx);
        w.render_frame(cx);
        let offset_mid = scroll.offset().y;
        assert!(
            offset_mid < before_offset - px(4.),
            "scroll should ease downward in sync: before={before_offset:?} mid={offset_mid:?}"
        );

        cx.background_executor().advance_clock(std::time::Duration::from_millis(200));
        w.simulate_next_frame(cx);
        w.render_frame(cx);
        let max_after = scroll.max_offset().y;
        let offset_after = scroll.offset().y;
        assert!(
            (max_during - max_after).abs() <= px(1.),
            "scroll max_offset jumped during send animation: during={max_during:?} after={max_after:?}"
        );
        assert!(
            (offset_after + max_after).abs() <= px(1.5),
            "scroll should settle at exact bottom: offset={offset_after:?} max={max_after:?}"
        );
        assert_eq!(model.read(cx).new_below, 0);

        // With reduced motion (page_animations = false), scroll snaps to bottom immediately.
        model.update(cx, |ws, cx| {
            ws.profile.preferences.page_animations = false;
            ws.control(ServerFrame::Message {
                message: Message {
                    id: 22,
                    channel: 1,
                    client_id: uuid::Uuid::new_v4(),
                    sender: "local".into(),
                    name: "Local".into(),
                    text: "instant bottom line".into(),
                    sent_at: 22,
                    recalled: false,
                    recalled_by_admin: false,state:Default::default(),
                    reply: None,
                },
            });
            cx.notify();
        });
        w.render_frame(cx);
        assert!(
            (scroll.offset().y + scroll.max_offset().y).abs() <= px(1.5),
            "reduced motion should snap to bottom immediately: offset={:?} max={:?}",
            scroll.offset().y,
            scroll.max_offset().y
        );
    });
}

#[gpui_kit::test]
fn report_accessible_actions_and_server_settings_scroll(cx: &mut TestAppContext) {
    use crate::i18n::tr;
    let (model, visual, _temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(720.)));
    visual.simulate_accessibility_activation();
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.snapshot.as_mut().unwrap().members[0].role = Role::Owner;
            cx.notify();
        });
        w.render_frame(cx);
        let tree: serde_json::Value =
            serde_json::from_str(&w.debug_a11y_tree_json().unwrap()).unwrap();
        let nodes = tree["nodes"].as_object().unwrap();
        for label in [tr("服务器操作"), tr("频道操作")] {
            assert!(
                nodes.values().any(|n| n["aria"]["label"] == label
                    && n["aria"]["on_action"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v == "Click"))),
                "missing actionable menu {label}"
            );
        }
        model.update(cx, |ws, cx| ws.open_server_settings(cx));
    });
    visual.run_until_parked();
    let handle = visual.update(|_, cx| model.read(cx).subwindows[&SubWindowKey::ServerSettings]);
    let mut settings = VisualTestContext::from_window(handle, visual);
    settings.simulate_accessibility_activation();
    settings.simulate_resize(size(px(900.), px(580.)));
    settings.update(|w, cx| {
        w.render_frame(cx);
        assert!(
            w.debug_a11y_tree_json()
                .unwrap()
                .contains("local-test-fingerprint")
        );
        w.click(("srv-nav", 1usize), cx);
        w.render_frame(cx);
        let tree = w.debug_a11y_tree_json().unwrap();
        for label in [tr("每频道消息上限"), tr("单条字数上限")] {
            assert!(tree.contains(label), "missing field {label}");
        }
        w.click(("srv-nav", 3usize), cx);
        w.render_frame(cx);
        let top = w.find("invite-create").bounds().top();
        w.scroll(
            "voice-service",
            gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., -22.)),
            cx,
        );
        w.render_frame(cx);
        assert_eq!(w.find("invite-create").bounds().top(), top);
        motion_frame(w, cx, 32);
        let middle = w.find("invite-create").bounds().top();
        assert!(middle < top);
        motion_frame(w, cx, 260);
        let button = w.find("invite-create");
        assert!(button.visible());
        assert!(button.bounds().top() < middle);
        assert!(
            w.debug_a11y_tree_json()
                .unwrap()
                .contains(tr("生成数量（1–500）"))
        );
    });
}

#[gpui_kit::test]
fn chat_features_completes_at_caret_with_keyboard_and_pointer(cx: &mut TestAppContext) {
    use gpui_kit::Focusable;
    let (model, visual, _dir, _rt) = client(cx);
    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            motion_chat(ws);
            ws.profile.preferences.page_animations = false;
            let s = ws.snapshot.as_mut().unwrap();
            let mut other = s.members[1].clone();
            other.id = "other".into();
            other.name = "Nora".into();
            s.members.push(other);
            cx.notify();
        });
        w.render_frame(cx);
        let input = model.read(cx).fields.compose.clone();
        input.read(cx).focus_handle(cx).focus(w, cx);
        w.input("集合 @", cx);
        w.render_frame(cx);
        assert!(w.find("mention-picker").visible());
        let option = w.find(("mention-choice", 0usize)).bounds();
        assert!(
            option.top() > px(0.) && option.bottom() < px(480.),
            "{option:?}"
        );
        w.press("down", cx);
        w.render_frame(cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert_eq!(input.read(cx).value().as_ref(), "集合 @Remote ");
        assert!(w.try_find("mention-picker").is_none());
        w.input("再叫 @or", cx);
        w.render_frame(cx);
        assert!(w.find(("mention-choice", 0usize)).visible());
        w.press("tab", cx);
        w.render_frame(cx);
        assert_eq!(input.read(cx).value().as_ref(), "集合 @Remote 再叫 @Nora ");
        w.input("@", cx);
        w.render_frame(cx);
        w.press("escape", cx);
        w.render_frame(cx);
        assert!(w.try_find("mention-picker").is_none());
        w.input("r", cx);
        w.render_frame(cx);
        w.click(("mention-choice", 0usize), cx);
        w.render_frame(cx);
        assert_eq!(
            input.read(cx).value().as_ref(),
            "集合 @Remote 再叫 @Nora @Remote "
        );
        assert!(input.read(cx).focus_handle(cx).is_focused(w));
        input.update(cx, |i, cx| {
            i.set_value("🕊 @re，后半句", w, cx);
            let caret = "🕊 @re".len();
            i.set_selected_range(caret..caret, cx);
        });
        w.render_frame(cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert_eq!(input.read(cx).value().as_ref(), "🕊 @Remote ，后半句");
        w.input("x", cx);
        assert_eq!(input.read(cx).value().as_ref(), "🕊 @Remote x，后半句");
    });
}

#[gpui_kit::test]
fn chat_features_links_open_on_plain_click_but_keep_drag_selection(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, point};
    let (model, visual, _dir, _rt) = client(cx);
    visual.simulate_resize(size(px(1080.), px(720.)));
    let bounds = visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            motion_chat(ws);
            ws.profile.preferences.page_animations = false;
            let log = ws.messages.get_mut(&1).unwrap();
            log.clear();
            let mut msg = motion_post(1);
            msg.text = "https://example.org/abc?foo=bar，试试 @Local 和 www.example.com".into();
            log.insert(1, msg);
            cx.notify();
        });
        w.render_frame(cx);
        w.find(("channel-text", 1usize)).bounds()
    });
    let start = point(bounds.left() + px(2.), bounds.top() + px(9.));
    let end = point(start.x + px(140.), start.y);
    visual.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    visual.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    visual.update(|w, cx| {
        w.render_frame(cx);
        let selected = gpui_kit::base::TextSelection::selected_text(w, cx);
        assert!(selected.contains("example"), "{selected:?} at {bounds:?}");
    });
    assert_eq!(visual.opened_url(), None);
    visual.simulate_mouse_down(end, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        visual.opened_url().as_deref(),
        Some("https://example.org/abc?foo=bar")
    );
}

fn motion_post(id: i64) -> pigeon_protocol::Message {
    pigeon_protocol::Message {
        id,
        channel: 1,
        client_id: uuid::Uuid::from_u128(id as u128),
        sender: "remote".into(),
        name: "Remote".into(),
        text: format!("A message for the scroll test {id}"),
        sent_at: id,
        recalled: false,
        recalled_by_admin: false,
        state: Default::default(),
        reply: None,
    }
}

fn motion_chat(ws: &mut Workspace) {
    ws.snapshot.as_mut().unwrap().channels[0].channel.text_only = true;
    ws.selected = Some(1);
    ws.text_ready = Some(1);
    ws.focused = true;
    ws.messages
        .insert(1, (1..=30).map(|id| (id, motion_post(id))).collect());
    ws.jump_to_bottom();
}

fn motion_frame(w: &mut gpui_kit::Window, cx: &mut gpui_kit::App, millis: u64) {
    cx.background_executor()
        .advance_clock(std::time::Duration::from_millis(millis));
    w.simulate_next_frame(cx);
    w.render_frame(cx);
}

#[gpui_kit::test]
fn motion_member_drawer_reverses_and_settles_on_blur(cx: &mut TestAppContext) {
    let (model, visual, _dir, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(710.)));
    visual.update(|w, _| w.activate_window());
    visual.run_until_parked();
    let narrow = visual.update(|w, cx| {
        assert!(w.is_window_active());
        w.render_frame(cx);
        let feed = w.find("message-feed").bounds();
        assert_eq!(
            w.find("channel-members").bounds().size.height,
            feed.size.height
        );
        let narrow = feed.size.width;
        w.click("toggle-channel-members", cx);
        w.render_frame(cx);
        assert_eq!(w.find("message-feed").bounds().size.width, narrow);
        motion_frame(w, cx, 65);
        let mid = w.find("message-feed").bounds().size.width;
        assert!(mid > narrow);
        w.click("toggle-channel-members", cx);
        w.render_frame(cx);
        assert_eq!(w.find("message-feed").bounds().size.width, mid);
        motion_frame(w, cx, 260);
        assert_eq!(w.find("message-feed").bounds().size.width, narrow);
        w.click("toggle-channel-members", cx);
        w.render_frame(cx);
        motion_frame(w, cx, 50);
        assert!(w.try_find("channel-members").is_some());
        narrow
    });
    visual.deactivate_window();
    visual.run_until_parked();
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert!(!w.is_window_active());
        assert!(!model.read(cx).focused);
        assert!(w.try_find("channel-members").is_none());
        assert!(w.find("message-feed").bounds().size.width > narrow);
    });
}

#[gpui_kit::test]
fn motion_chat_keeps_the_tail_pinned_during_reflow_and_changes(cx: &mut TestAppContext) {
    use pigeon_protocol::ServerFrame;
    let (model, visual, _dir, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(710.)));
    visual.update(|w, _| w.activate_window());
    visual.run_until_parked();
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            motion_chat(ws);
            for msg in ws.messages.get_mut(&1).unwrap().values_mut() {
                msg.text = "wrap the line when the drawer opens ".repeat(4);
            }
            cx.notify();
        });
        w.render_frame(cx);
        let scroll = model.read(cx).scroll.clone();
        for toggle in [
            "toggle-channel-members",
            "emoji-picker",
            "toggle-channel-members",
            "emoji-picker",
        ] {
            w.click(toggle, cx);
            w.render_frame(cx);
            for ms in [36, 48, 80, 100] {
                motion_frame(w, cx, ms);
                assert_eq!(scroll.offset().y, -scroll.max_offset().y, "{toggle}");
            }
        }
        let mut post = motion_post(30);
        let key = post.client_id;
        post.state.pinned = true;
        model.update(cx, |ws, cx| {
            ws.control(ServerFrame::MessageChanged { message: post });
            cx.notify();
        });
        w.render_frame(cx);
        motion_frame(w, cx, 80);
        assert!(model.read(cx).motion.posts.emphasis(key) > 0.5);
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        motion_frame(w, cx, 320);
        assert_eq!(model.read(cx).motion.posts.emphasis(key), 0.);
    });

    visual.deactivate_window();
    visual.run_until_parked();
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            assert!(!ws.focused);
            ws.control(ServerFrame::Message {
                message: motion_post(31),
            });
            cx.notify();
        });
        w.render_frame(cx);
        let ws = model.read(cx);
        assert!(!ws.scrolling.following());
        assert_eq!(ws.scroll.offset().y, -ws.scroll.max_offset().y);
    });
}

#[gpui_kit::test]
fn motion_tree_and_emoji_interpolate_natural_heights(cx: &mut TestAppContext) {
    let (model, visual, _dir, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(710.)));
    visual.update(|w, _| w.activate_window());
    visual.run_until_parked();
    visual.update(|w, cx| {
        w.render_frame(cx);
        let next = ("room", 2usize);
        let first = w.find(next).bounds().top();
        w.click(("expand-room", 1usize), cx);
        w.render_frame(cx);
        assert_eq!(w.find(next).bounds().top(), first);
        motion_frame(w, cx, 70);
        let mid = w.find(next).bounds().top();
        motion_frame(w, cx, 200);
        let last = w.find(next).bounds().top();
        assert!(last < mid && mid < first, "{first:?} {mid:?} {last:?}");
        w.click(("expand-room", 1usize), cx);
        w.render_frame(cx);
        motion_frame(w, cx, 90);
        let mid = w.find(next).bounds().top();
        assert!(last < mid && mid < first, "{last:?} {mid:?} {first:?}");
        motion_frame(w, cx, 240);
        assert_eq!(w.find(next).bounds().top(), first);

        let scroll = model.read(cx).scroll.clone();
        let tall = scroll.bounds().size.height;
        w.click("emoji-picker", cx);
        w.render_frame(cx);
        assert_eq!(scroll.bounds().size.height, tall);
        motion_frame(w, cx, 90);
        let mid = scroll.bounds().size.height;
        motion_frame(w, cx, 240);
        let short = scroll.bounds().size.height;
        assert!(short < mid && mid < tall, "{tall:?} {mid:?} {short:?}");
        w.click("emoji-picker", cx);
        w.render_frame(cx);
        motion_frame(w, cx, 65);
        let mid = scroll.bounds().size.height;
        assert!(short < mid && mid < tall);
        cx.set_reduce_motion(true);
        w.render_frame(cx);
        assert_eq!(scroll.bounds().size.height, tall);
        assert!(w.try_find(("emoji", 0usize)).is_none());
    });
}

#[gpui_kit::test]
fn removing_a_focused_input_keeps_page_shortcuts_working(cx: &mut TestAppContext) {
    use gpui_kit::Focusable;
    let (model, visual, _tmp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(690.)));
    visual.update(|w, cx| {
        w.render_frame(cx);
        for enabled in [true, false] {
            model.update(cx, |ws, cx| {
                ws.profile.preferences.page_animations = enabled;
                cx.set_reduce_motion(!enabled);
                cx.notify();
            });
            let compose = model.read(cx).fields.compose.read(cx).focus_handle(cx);
            compose.focus(w, cx);
            w.render_frame(cx);
            assert!(compose.is_focused(w));
            w.press("ctrl-,", cx);
            w.render_frame(cx);
            assert!(model.read(cx).panel == Panel::Settings);
            w.press("escape", cx);
            w.render_frame(cx);
            assert!(model.read(cx).panel == Panel::Chat);
        }
    });
}

#[gpui_kit::test]
fn user_scroll_wins_over_receipts_and_jump_button_never_resizes_the_feed(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, ScrollEvent, point};
    use pigeon_protocol::ServerFrame;
    let (model, visual, _dir, _rt) = client(cx);
    visual.simulate_resize(size(px(1080.), px(720.)));
    let (position, scroll) = visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            motion_chat(ws);
            cx.notify();
        });
        w.render_frame(cx);
        let scroll = model.read(cx).scroll.clone();
        assert!(scroll.max_offset().y > px(500.));
        (scroll.bounds().center(), scroll)
    });
    let initial = scroll.offset().y;
    let height = scroll.bounds().size.height;
    visual.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Lines(point(0., 3.)),
        ..Default::default()
    });
    visual.update(|w, cx| {
        // The wheel target changed, but its first frame hasn't run yet.
        assert_eq!(initial, scroll.offset().y);
        model.update(cx, |ws, cx| {
            ws.control(ServerFrame::Message {
                message: motion_post(31),
            });
            assert_eq!(ws.new_below, 1);
            cx.notify();
        });
        w.render_frame(cx);
        assert_eq!(scroll.bounds().size.height, height);
        motion_frame(w, cx, 250);
        assert!(scroll.offset().y > initial);
        assert!(w.find("jump-latest").visible());
        let away = scroll.offset().y;
        w.click("jump-latest", cx);
        w.render_frame(cx);
        assert_eq!(scroll.offset().y, away);
        assert_eq!(scroll.bounds().size.height, height);
        motion_frame(w, cx, 35);
        assert!(scroll.offset().y < away);
        assert!(scroll.offset().y > -scroll.max_offset().y);
    });
    let before = scroll.offset().y;
    visual.simulate_event(ScrollEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(22.))),
        ..Default::default()
    });
    visual.update(|w, cx| {
        motion_frame(w, cx, 300);
        assert!((scroll.offset().y - before - px(22.)).abs() < px(1.));
        model.update(cx, |ws, cx| {
            ws.receive_post(uuid::Uuid::new_v4(), true);
            assert_eq!(ws.new_below, 0);
            assert!(!ws.scrolling.following());
            cx.notify();
        });
    });
}

#[gpui_kit::test]
fn history_prepends_keep_the_reading_boundary_and_hover_actions_local(cx: &mut TestAppContext) {
    use pigeon_protocol::ServerFrame;
    let (model, visual, _dir, _rt) = client(cx);
    visual.simulate_resize(size(px(1080.), px(720.)));
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            motion_chat(ws);
            ws.messages.get_mut(&1).unwrap().retain(|id, _| *id > 10);
            ws.history_more.insert(1, true);
            cx.notify();
        });
        w.render_frame(cx);
        let scroll = model.read(cx).scroll.clone();
        scroll.set_offset(Default::default());
        w.render_frame(cx);
        let first = w.find(("message-row", 11usize)).bounds();
        model.update(cx, |ws, cx| {
            ws.control(ServerFrame::History {
                channel: 1,
                messages: (1..=10).map(motion_post).collect(),
                more: false,
                before: Some(11),
            });
            cx.notify();
        });
        w.render_frame(cx);
        let after = w.find(("message-row", 11usize)).bounds();
        assert!(
            (after.top() - first.top()).abs() <= px(1.),
            "anchor {first:?} -> {after:?}"
        );
        assert!(w.try_find(("msg-quick-copy", 11usize)).is_none());
        w.hover(("message-row", 11usize), cx);
        motion_frame(w, cx, 130);
        assert!(w.find(("msg-quick-copy", 11usize)).visible());
        assert!(w.try_find(("msg-quick-copy", 12usize)).is_none());
        assert_eq!(w.find(("message-row", 11usize)).bounds(), after);
        w.hover(("message-row", 12usize), cx);
        motion_frame(w, cx, 220);
        assert!(w.try_find(("msg-quick-copy", 11usize)).is_none());
        assert!(w.find(("msg-quick-copy", 12usize)).visible());
    });
}

#[gpui_kit::test]
fn live_burst_retargets_quote_centers_and_reduced_motion_settles(cx: &mut TestAppContext) {
    use pigeon_protocol::ServerFrame;
    let (model, visual, _dir, _rt) = client(cx);
    visual.simulate_resize(size(px(1080.), px(720.)));
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            motion_chat(ws);
            cx.notify();
        });
        w.render_frame(cx);
        let scroll = model.read(cx).scroll.clone();
        let start = scroll.offset().y;
        for id in 31..=34 {
            let before = scroll.offset().y;
            model.update(cx, |ws, cx| {
                ws.control(ServerFrame::Message {
                    message: motion_post(id),
                });
                cx.notify();
            });
            w.render_frame(cx);
            assert_eq!(scroll.offset().y, before);
            motion_frame(w, cx, 24);
            assert!(scroll.offset().y < before && scroll.offset().y > -scroll.max_offset().y);
        }
        assert!(scroll.offset().y < start - px(40.));
        motion_frame(w, cx, 350);
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert_eq!(model.read(cx).new_below, 0);
        model.update(cx, |ws, cx| {
            ws.emoji = true;
            cx.notify();
        });
        w.render_frame(cx);
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        model.update(cx, |ws, cx| {
            ws.jump_to_message(1, 9, cx);
            cx.notify();
        });
        w.render_frame(cx);
        motion_frame(w, cx, 45);
        let mid = scroll.offset().y;
        assert!(mid > -scroll.max_offset().y);
        motion_frame(w, cx, 500);
        assert!(scroll.offset().y > mid);
        let target = w.find(("message-row", 9usize)).bounds();
        assert!((target.center().y - scroll.bounds().center().y).abs() < px(2.));
        assert!(w.find("jump-latest").visible());
        w.click("jump-latest", cx);
        w.render_frame(cx);
        motion_frame(w, cx, 30);
        assert!(model.read(cx).scrolling.following());
        model.update(cx, |ws, cx| {
            ws.profile.preferences.page_animations = false;
            cx.notify();
        });
        w.render_frame(cx);
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
        assert!(!model.read(cx).scrolling.following());
        motion_frame(w, cx, 350);
        assert_eq!(scroll.offset().y, -scroll.max_offset().y);
    });
}

#[gpui_kit::test]
fn text_channel_selection_context_menu_quote_and_recall_work(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, point};
    use pigeon_protocol::{Message, ServerFrame, TextState};

    let (model, visual, _dir, _rt) = client(cx);
    visual.simulate_resize(size(px(1080.), px(720.)));
    let (msg1_bounds, feed_empty_point) = visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            let state = ws.snapshot.as_mut().unwrap();
            state.channels[0].channel.text_only = true;
            state.room = None;
            state.unread = vec![TextState {
                channel: 1,
                oldest: 1,
                latest: 2,
                unread: 0,
            }];
            ws.selected = Some(1);
            ws.text_ready = Some(1);
            ws.profile.preferences.page_animations = false;
            let log = ws.messages.entry(1).or_default();
            log.insert(
                1,
                Message {
                    id: 1,
                    channel: 1,
                    client_id: uuid::Uuid::new_v4(),
                    sender: "remote".into(),
                    name: "Remote".into(),
                    text: "selectable hello world".into(),
                    sent_at: 1,
                    recalled: false,
                    recalled_by_admin: false,
                    state: Default::default(),
                    reply: None,
                },
            );
            log.insert(
                2,
                Message {
                    id: 2,
                    channel: 1,
                    client_id: uuid::Uuid::new_v4(),
                    sender: "local".into(),
                    name: "Local".into(),
                    text: "my own replyable post".into(),
                    sent_at: 2,
                    recalled: false,
                    recalled_by_admin: false,
                    state: Default::default(),
                    reply: None,
                },
            );
            cx.notify();
        });
        w.render_frame(cx);
        let b1 = w.find(("channel-text", 1usize)).bounds();
        let messages = w.find("messages").bounds();
        (b1, point(messages.center().x, messages.bottom() - px(24.)))
    });

    // Drag-select text inside the Discord message row and verify TextSelection captures it.
    let start = point(msg1_bounds.left() + px(4.), msg1_bounds.center().y);
    let end = point(msg1_bounds.left() + px(160.), msg1_bounds.center().y);
    visual.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    visual.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    visual.update(|w, cx| {
        w.render_frame(cx);
        let selected = gpui_kit::base::TextSelection::selected_text(w, cx);
        assert!(
            selected.contains("hello") || selected.contains("selectable"),
            "expected selectable message text, got {selected:?}"
        );
    });

    // Right-click a message opens context menu.
    visual.update(|w, cx| {
        w.right_click(("message-row", 1usize), cx);
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.find("popup-menu").visible());
        w.press("escape", cx);
    });

    // Right-click empty text channel feed opens feed context menu.
    visual.simulate_mouse_down(feed_empty_point, MouseButton::Right, Modifiers::default());
    visual.simulate_mouse_up(feed_empty_point, MouseButton::Right, Modifiers::default());
    visual.run_until_parked();
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.find("popup-menu").visible());
        w.press("escape", cx);
    });

    // Start quote reply -> preview bar appears above composer, Escape cancels it.
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            let msg = ws.messages[&1][&1].clone();
            ws.start_reply(1, &msg, w, cx);
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("reply-preview-bar").visible());
        assert_eq!(model.read(cx).active_reply().map(|r| r.id), Some(1));
        w.click("cancel-reply", cx);
        w.render_frame(cx);
        assert!(w.try_find("reply-preview-bar").is_none());
    });

    // Recall own message -> tombstone + Re-edit restores text into composer.
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.recalled_drafts
                .insert((1, 2), "my own replyable post".into());
            ws.control(ServerFrame::MessageRecalled {
                channel: 1,
                message_id: 2,
                by_admin: false,
            });
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find(("channel-recalled", 2usize)).visible());
        w.click(("reedit-recalled", 2usize), cx);
        assert_eq!(
            model.read(cx).fields.compose.read(cx).value().as_str(),
            "my own replyable post"
        );
    });
}

#[gpui_kit::test]
fn media_viewer_supports_light_theme_drag_pan_wheel_zoom_and_rotate(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, ScrollDelta, ScrollEvent, point};
    use pigeon_protocol::files::*;
    use std::time::{Duration, Instant};

    let (model, visual, dir, _rt) = client(cx);
    // MediaViewer decodes full-resolution images on the Tokio runtime and wakes GPUI.
    visual.executor().allow_parking();
    let img_path = dir.path().join("wide.png");
    image::RgbaImage::new(800, 400).save(&img_path).unwrap();
    let offer = _rt
        .block_on(pigeon_client::transfer::describe(
            &img_path,
            Target::Room(1),
            Route::Upload,
            String::new(),
        ))
        .unwrap();
    let file_id = offer.id;

    visual.update(|_, cx| {
        model.update(cx, |ws, cx| {
            ws.files.policy = Some(Policy {
                enabled: true,
                channel: true,
                previews: true,
                images: true,
                ..Default::default()
            });
            ws.files.sources.insert(file_id, img_path.clone());
            ws.files.cards.insert(
                file_id,
                Card {
                    file: offer,
                    sender: "local".into(),
                    author: "Local".into(),
                    created: 1,
                    expires: i64::MAX,
                    unavailable: None,
                },
            );
            ws.request_viewer_public(file_id, cx);
            cx.notify();
        });
    });

    // Wait for async full-resolution image decode in the Media sub-window.
    let start = Instant::now();
    loop {
        visual.run_until_parked();
        let ready = visual
            .update(|_, cx| model.read(cx).subwindows.get(&SubWindowKey::Media).copied())
            .and_then(|handle| {
                visual
                    .update_window(handle, |_, w, cx| {
                        w.render_frame(cx);
                        w.try_find("viewer-image").is_some()
                    })
                    .ok()
            })
            .unwrap_or(false);
        if ready {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "media viewer did not load"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    let handle = visual.update(|_, cx| model.read(cx).subwindows[&SubWindowKey::Media]);

    // 1. Initial aspect ratio ~2:1 (800x400), zoom buttons & toolbar present.
    let (canvas_center, initial_img) = visual
        .update_window(handle, |_, w, cx| {
            w.render_frame(cx);
            assert!(w.find("zoom-out").visible());
            assert!(w.find("zoom-fit").visible());
            assert!(w.find("zoom-in").visible());
            assert!(w.find("zoom-actual").visible());
            assert!(w.find("media-rotate").visible());
            assert!(w.find("media-copy").visible());
            assert!(w.find("viewer-save").visible());
            assert!(w.find("media-more").visible());
            let c = w.find("viewer-canvas").bounds();
            let i = w.find("viewer-image").bounds();
            assert!(
                i.size.width > i.size.height,
                "expected landscape image: {i:?}"
            );
            (c.center(), i)
        })
        .unwrap();

    // 2. Mouse wheel scroll UP zooms IN; scroll DOWN zooms OUT.
    visual
        .update_window(handle, |_, w, cx| {
            w.dispatch_event(
                gpui_kit::PlatformInput::Scroll(ScrollEvent {
                    position: canvas_center,
                    delta: ScrollDelta::Lines(point(0., 2.)),
                    ..Default::default()
                }),
                cx,
            );
            w.render_frame(cx);
            let zoomed_in = w.find("viewer-image").bounds();
            assert!(
                zoomed_in.size.width > initial_img.size.width + px(20.),
                "wheel up should zoom in: before={initial_img:?} after={zoomed_in:?}"
            );
            w.dispatch_event(
                gpui_kit::PlatformInput::Scroll(ScrollEvent {
                    position: canvas_center,
                    delta: ScrollDelta::Lines(point(0., -1.)),
                    ..Default::default()
                }),
                cx,
            );
            w.render_frame(cx);
            let zoomed_back = w.find("viewer-image").bounds();
            assert!(
                zoomed_back.size.width < zoomed_in.size.width,
                "wheel down should zoom out: in={zoomed_in:?} back={zoomed_back:?}"
            );
        })
        .unwrap();

    // 3. Left-click drag pans the image smoothly.
    visual
        .update_window(handle, |_, w, cx| {
            let before = w.find("viewer-image").bounds();
            w.dispatch_event(
                gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                    position: canvas_center,
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: Modifiers::default(),
                    first_mouse: false,
                }),
                cx,
            );
            w.dispatch_event(
                gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                    position: point(canvas_center.x + px(55.), canvas_center.y + px(35.)),
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
            w.dispatch_event(
                gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                    position: point(canvas_center.x + px(55.), canvas_center.y + px(35.)),
                    button: MouseButton::Left,
                    click_count: 1,
                    modifiers: Modifiers::default(),
                }),
                cx,
            );
            w.render_frame(cx);
            let after = w.find("viewer-image").bounds();
            assert!(
                after.origin.x > before.origin.x + px(40.)
                    && after.origin.y > before.origin.y + px(25.),
                "drag pan should move image: before={before:?} after={after:?}"
            );

            // 4. 1:1 button sets exact 100% scale (800x400), Rotate flips orientation to portrait!
            w.click("zoom-actual", cx);
            w.render_frame(cx);
            let actual = w.find("viewer-image").bounds();
            assert!(
                (actual.size.width - px(800.)).abs() < px(4.)
                    && (actual.size.height - px(400.)).abs() < px(4.),
                "1:1 should show 800x400, got {actual:?}"
            );

            w.click("media-rotate", cx);
            w.render_frame(cx);
            let rotated = w.find("viewer-image").bounds();
            assert!(
                rotated.size.height > rotated.size.width,
                "90° rotation should flip 800x400 to portrait: {rotated:?}"
            );

            assert!(
                w.try_find("media-close").is_none(),
                "image viewer should not render a duplicate header close button"
            );
            w.press("escape", cx);
        })
        .unwrap();
}

#[gpui_kit::test]
fn inline_media_posts_size_tightly_across_window_and_image_dimensions(cx: &mut TestAppContext) {
    use gpui_kit::RenderImage;
    use pigeon_protocol::files::*;
    use std::sync::Arc;

    let (model, visual, dir, _rt) = client(cx);
    let make_render = |w: u32, h: u32| {
        Arc::new(RenderImage::new(vec![image::Frame::new(
            image::RgbaImage::new(w, h),
        )]))
    };
    let dummy_path = dir.path().join("img.png");
    std::fs::write(&dummy_path, b"stub").unwrap();

    // Insert 4 inline image posts: wide landscape, tall portrait, small square, unloaded placeholder.
    struct Case {
        name: &'static str,
        dims: Option<(u32, u32)>,
        ratio: f32,
        max_w: f32,
        max_h: f32,
    }
    let cases = [
        Case {
            name: "wide.png",
            dims: Some((720, 405)),
            ratio: 720. / 405.,
            max_w: 688.,
            max_h: 387.,
        },
        Case {
            name: "tall.png",
            dims: Some((270, 480)),
            ratio: 270. / 480.,
            max_w: 241.875,
            max_h: 430.,
        },
        Case {
            name: "small.png",
            dims: Some((200, 200)),
            ratio: 1.0,
            max_w: 200.,
            max_h: 200.,
        },
        Case {
            name: "unloaded.png",
            dims: None,
            ratio: 16. / 9.,
            max_w: 320.,
            max_h: 180.,
        },
    ];

    visual.update(|_, cx| {
        model.update(cx, |ws, cx| {
            let state = ws.snapshot.as_mut().unwrap();
            state.channels[0].channel.text_only = true;
            state.room = None;
            ws.selected = Some(1);
            ws.text_ready = Some(1);
            ws.profile.preferences.page_animations = false;
            ws.files.policy = Some(Policy {
                enabled: true,
                channel: true,
                images: true,
                previews: true,
                store: true,
                downloads: true,
                ..Default::default()
            });
            for (idx, case) in cases.iter().enumerate() {
                let id = uuid::Uuid::from_u128(100 + idx as u128);
                ws.files.cards.insert(
                    id,
                    Card {
                        file: Offer {
                            id,
                            target: Target::Room(1),
                            route: Route::Upload,
                            name: case.name.into(),
                            size: 1024,
                            sha256: "0".repeat(64),
                            caption: String::new(),
                            width: None,
                            height: None,
                        },
                        sender: "local".into(),
                        author: "Local".into(),
                        created: 10 + idx as i64,
                        expires: i64::MAX,
                        unavailable: None,
                    },
                );
                if let Some((w, h)) = case.dims {
                    ws.files.sources.insert(id, dummy_path.clone());
                    ws.files.previews.insert(id, make_render(w, h));
                }
            }
            cx.notify();
        });
    });

    for (win_w, win_h) in [(2560., 1440.), (1920., 1080.), (1080., 720.), (790., 540.)] {
        visual.simulate_resize(size(px(win_w), px(win_h)));
        visual.update(|w, cx| {
            w.render_frame(cx);
            for (idx, case) in cases.iter().enumerate() {
                let img_bounds = w.find(("expand-image", idx)).bounds();
                let row_bounds = w.find(("media-post-row", idx)).bounds();
                let iw = f32::from(img_bounds.size.width);
                let ih = f32::from(img_bounds.size.height);
                let rh = f32::from(row_bounds.size.height);
                assert!(
                    iw > 10. && ih > 10.,
                    "win=({win_w}x{win_h}) {} collapsed: img={img_bounds:?}",
                    case.name
                );
                assert!(
                    iw <= case.max_w + 1.5 && ih <= case.max_h + 1.5,
                    "win=({win_w}x{win_h}) {} exceeded max ({}x{}): img={img_bounds:?}",
                    case.name,
                    case.max_w,
                    case.max_h
                );
                assert!(
                    (ih - iw / case.ratio).abs() <= 2.5,
                    "win=({win_w}x{win_h}) {} aspect ratio distorted (ratio={}): img={img_bounds:?}",
                    case.name,
                    case.ratio
                );
                // Loaded inline posts use floating hover actions (author meta + padding ~35px);
                // unloaded placeholders also render the inline action bar (~28px) underneath.
                let overhead = if case.dims.is_some() { 45. } else { 80. };
                assert!(
                    rh <= ih + overhead,
                    "win=({win_w}x{win_h}) {} post row has excess vertical gap: row_h={rh} img_h={ih}",
                    case.name
                );
            }
            // The next post must sit directly below the image with no blank void.
            let img0 = w.find(("expand-image", 0usize)).bounds();
            let row1 = w.find(("media-post-row", 1usize)).bounds();
            let gap = f32::from(row1.top() - img0.bottom());
            assert!(
                (0. ..=24.).contains(&gap),
                "win=({win_w}x{win_h}) excessive void below image: gap={gap}"
            );
        });
    }
}

#[gpui_kit::test]
fn window_size_memory_persists_main_and_subwindows_and_resets(cx: &mut TestAppContext) {
    use pigeon_client::WindowState;

    let (model, visual, temp, _rt) = client(cx);

    // 1. Resizing main window records new dimensions and ignores degenerate minimized sizes.
    visual.simulate_resize(size(px(1360.), px(840.)));
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(
            model.read(cx).profile.preferences.window,
            WindowState {
                width: 1360,
                height: 840,
                maximized: false,
            }
        );
    });
    // Degenerate 0x0 resize (e.g. minimized window) must NOT overwrite remembered dimensions.
    visual.simulate_resize(size(px(0.), px(0.)));
    visual.update(|_, cx| {
        assert_eq!(
            model.read(cx).profile.preferences.window,
            WindowState {
                width: 1360,
                height: 840,
                maximized: false,
            }
        );
    });
    visual.simulate_resize(size(px(1360.), px(840.)));

    // Flushing writes remembered main window size to ProfileStore on disk.
    visual.update(|_, cx| {
        model.update(cx, |ws, _| ws.flush_window_bounds());
    });
    let saved = ProfileStore::open(temp.path().to_owned())
        .unwrap()
        .profile()
        .unwrap();
    assert_eq!(
        saved.preferences.window,
        WindowState {
            width: 1360,
            height: 840,
            maximized: false,
        }
    );

    // 2. restore_window_bounds respects Windowed / Maximized and clamps oversized dimensions to display.
    visual.update(|_, cx| {
        let normal = crate::workspace::restore_window_bounds(
            WindowState {
                width: 1000,
                height: 620,
                maximized: false,
            },
            crate::workspace::main_min_size(),
            cx,
        );
        assert!(matches!(normal, gpui_kit::WindowBounds::Windowed(_)));
        assert_eq!(normal.get_bounds().size, size(px(1000.), px(620.)));

        let maxed = crate::workspace::restore_window_bounds(
            WindowState {
                width: 5000,
                height: 4000,
                maximized: true,
            },
            crate::workspace::main_min_size(),
            cx,
        );
        assert!(matches!(maxed, gpui_kit::WindowBounds::Maximized(_)));
        if let Some(display) = cx.primary_display() {
            let avail = display.visible_bounds().size;
            assert!(maxed.get_bounds().size.width <= avail.width);
            assert!(maxed.get_bounds().size.height <= avail.height);
        }
    });

    // 3. Sub-window resize is captured, persisted on close, and restored when reopened.
    visual.update(|_, cx| {
        model.update(cx, |ws, cx| {
            ws.snapshot.as_mut().unwrap().members[0].role = Role::Owner;
            ws.open_bans_window(cx);
        });
    });
    visual.run_until_parked();
    let bans_handle = visual.update(|_, cx| model.read(cx).subwindows[&SubWindowKey::Bans]);
    visual
        .update_window(bans_handle, |_, w, cx| {
            w.resize(size(px(720.), px(560.)));
            w.render_frame(cx);
        })
        .unwrap();
    // Simulate closing sub-window via Escape -> triggers cx.on_release -> flushes bounds.
    with_subwindow(visual, &model, &SubWindowKey::Bans, |w, cx| {
        w.press("escape", cx);
    });
    visual.run_until_parked();
    let saved_after_sub = ProfileStore::open(temp.path().to_owned())
        .unwrap()
        .profile()
        .unwrap();
    assert_eq!(
        saved_after_sub
            .preferences
            .subwindow_sizes
            .get("bans")
            .copied(),
        Some(WindowState {
            width: 720,
            height: 560,
            maximized: false,
        })
    );

    // Reopening Bans sub-window restores the remembered 720x560 size!
    visual.update(|_, cx| {
        model.update(cx, |ws, cx| ws.open_bans_window(cx));
    });
    visual.run_until_parked();
    with_subwindow(visual, &model, &SubWindowKey::Bans, |w, _| {
        assert_eq!(w.viewport_size(), size(px(720.), px(560.)));
    });
    with_subwindow(visual, &model, &SubWindowKey::Bans, |w, cx| {
        w.press("escape", cx);
    });
    visual.run_until_parked();

    // 4. Settings -> Appearance "恢复默认大小" button resets both main and sub-window sizes.
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.open_settings(SettingsPage::Appearance);
            cx.notify();
        });
        w.render_frame(cx);
        w.click("reset-window-size", cx);
        w.render_frame(cx);
        let prefs = &model.read(cx).profile.preferences;
        assert_eq!(prefs.window, WindowState::default());
        assert!(prefs.subwindow_sizes.is_empty());
    });
    let reset = ProfileStore::open(temp.path().to_owned())
        .unwrap()
        .profile()
        .unwrap();
    assert_eq!(reset.preferences.window, WindowState::default());
    assert!(reset.preferences.subwindow_sizes.is_empty());
}

#[gpui_kit::test]
fn channel_switch_preserves_image_layout_without_reflow(cx: &mut TestAppContext) {
    use pigeon_protocol::{Message, TextState, files::*};

    let make_render = |w: u32, h: u32| {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([0x40, 0x80, 0xc0, 0xff]));
        std::sync::Arc::new(gpui_kit::RenderImage::new(vec![image::Frame::new(img)]))
    };

    let (model, visual, temp, _rt) = client(cx);
    visual.simulate_resize(size(px(1600.), px(960.)));
    let img_id = uuid::Uuid::from_u128(9001);
    let cold_id = uuid::Uuid::from_u128(9002);
    let dummy_path = temp.path().join("warm.png");
    std::fs::write(&dummy_path, b"png").unwrap();

    // Setup two text channels: room 1 (with text + warm image) and room 2 (with text + cold known-dim image).
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.profile.preferences.page_animations = false;
            let state = ws.snapshot.as_mut().unwrap();
            state.channels[0].channel.text_only = true;
            state.channels[1].channel.text_only = true;
            state.unread = vec![
                TextState {
                    channel: 1,
                    oldest: 1,
                    latest: 2,
                    unread: 0,
                },
                TextState {
                    channel: 2,
                    oldest: 1,
                    latest: 1,
                    unread: 0,
                },
            ];
            ws.selected = Some(1);
            ws.text_ready = Some(1);
            ws.files.policy = Some(Policy {
                enabled: true,
                channel: true,
                images: true,
                previews: true,
                store: true,
                downloads: true,
                ..Default::default()
            });
            for (id, text, at) in [(1, "before image", 10), (2, "after image", 30)] {
                ws.messages.entry(1).or_default().insert(
                    id,
                    Message {
                        id,
                        client_id: uuid::Uuid::new_v4(),
                        channel: 1,
                        sender: "local".into(),
                        name: "Local".into(),
                        text: text.into(),
                        sent_at: at,
                        recalled: false,
                        recalled_by_admin: false,
                        state: Default::default(),
                        reply: None,
                    },
                );
            }
            ws.files.cards.insert(
                img_id,
                Card {
                    file: Offer {
                        id: img_id,
                        target: Target::Room(1),
                        route: Route::Upload,
                        name: "warm.png".into(),
                        size: 4096,
                        sha256: "0".repeat(64),
                        caption: String::new(),
                        width: None,
                        height: None,
                    },
                    sender: "local".into(),
                    author: "Local".into(),
                    created: 20,
                    expires: i64::MAX,
                    unavailable: None,
                },
            );
            ws.files.sources.insert(img_id, dummy_path.clone());
            ws.files.previews.insert(img_id, make_render(720, 405));
            ws.files.cache_dims(img_id, 720, 405);
            cx.notify();
        });
        w.render_frame(cx);
    });

    // Record exact warm image & post bounds before switching channels.
    let (warm_img_before, warm_row_before) = visual.update(|w, cx| {
        w.render_frame(cx);
        (
            w.find(("expand-image", 0usize)).bounds(),
            w.find(("media-post-row", 0usize)).bounds(),
        )
    });

    // Switch to room 2 (with a cold image carrying Offer width/height), then verify zero reflow on decode.
    let (cold_img_loading, cold_row_loading) = visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.select_channel(2, w, cx);
            ws.text_ready = Some(2);
            ws.file_event(FileEvent::Page {
                request: None,
                room: Some(2),
                cards: vec![Card {
                    file: Offer {
                        id: cold_id,
                        target: Target::Room(2),
                        route: Route::Upload,
                        name: "cold.png".into(),
                        size: 4096,
                        sha256: "0".repeat(64),
                        caption: String::new(),
                        width: Some(1920),
                        height: Some(1080),
                    },
                    sender: "remote".into(),
                    author: "Remote".into(),
                    created: 50,
                    expires: i64::MAX,
                    unavailable: None,
                }],
                more: false,
                first: true,
            });
            cx.notify();
        });
        w.render_frame(cx);
        (
            w.find(("expand-image", 0usize)).bounds(),
            w.find(("media-post-row", 0usize)).bounds(),
        )
    });
    // Now finish decoding the cold image -> dimensions and row height must stay identical (0px reflow).
    let (cold_img_loaded, cold_row_loaded) = visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.files.sources.insert(cold_id, dummy_path.clone());
            ws.files.previews.insert(cold_id, make_render(720, 405));
            cx.notify();
        });
        w.render_frame(cx);
        (
            w.find(("expand-image", 0usize)).bounds(),
            w.find(("media-post-row", 0usize)).bounds(),
        )
    });
    assert!(
        (f32::from(cold_img_loading.size.width) - f32::from(cold_img_loaded.size.width)).abs()
            < 1.0
            && (f32::from(cold_img_loading.size.height) - f32::from(cold_img_loaded.size.height))
                .abs()
                < 1.0,
        "cold image box shifted on decode: {cold_img_loading:?} -> {cold_img_loaded:?}"
    );
    assert!(
        (f32::from(cold_row_loading.size.height) - f32::from(cold_row_loaded.size.height)).abs()
            < 1.0,
        "cold media row shifted height on decode: {cold_row_loading:?} -> {cold_row_loaded:?}"
    );

    // Switch back to room 1: even BEFORE FileEvent::Page returns, cached messages + card + decoded preview
    // must render immediately at the exact same bounds with zero reflow!
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.select_channel(1, w, cx);
            assert!(ws.files.previews.contains_key(&img_id));
            assert!(ws.messages.contains_key(&1));
            cx.notify();
        });
        w.render_frame(cx);
        let warm_img_after = w.find(("expand-image", 0usize)).bounds();
        let warm_row_after = w.find(("media-post-row", 0usize)).bounds();
        assert!(
            (f32::from(warm_img_before.size.width) - f32::from(warm_img_after.size.width)).abs()
                < 1.0
                && (f32::from(warm_img_before.size.height) - f32::from(warm_img_after.size.height))
                    .abs()
                    < 1.0,
            "warm image box changed across channel switch: {warm_img_before:?} -> {warm_img_after:?}"
        );
        assert!(
            (f32::from(warm_row_before.size.height) - f32::from(warm_row_after.size.height)).abs()
                < 1.0,
            "warm media row height changed across channel switch: {warm_row_before:?} -> {warm_row_after:?}"
        );
    });
}

#[gpui_kit::test]
fn animated_gif_viewer_and_hidden_staging_details_for_members(cx: &mut TestAppContext) {
    use image::codecs::gif::GifEncoder;
    use pigeon_protocol::{TextState, files::*};
    use std::time::{Duration, Instant};

    let (model, visual, dir, _rt) = client(cx);
    visual.executor().allow_parking();
    let gif_path = dir.path().join("dance.gif");
    let mut bytes = Vec::new();
    {
        let mut encoder = GifEncoder::new(&mut bytes);
        for (i, rgb) in [[220u8, 40, 40], [40, 200, 80], [50, 90, 240]]
            .into_iter()
            .enumerate()
        {
            encoder
                .encode_frame(image::Frame::from_parts(
                    image::RgbaImage::from_pixel(
                        32,
                        24,
                        image::Rgba([rgb[0], rgb[1], rgb[2], 255]),
                    ),
                    0,
                    0,
                    image::Delay::from_numer_denom_ms(if i == 0 { 0 } else { 80 }, 1),
                ))
                .unwrap();
        }
    }
    std::fs::write(&gif_path, &bytes).unwrap();
    let sha256 = hex::encode(ring::digest::digest(&ring::digest::SHA256, &bytes));
    let gif_id = uuid::Uuid::new_v4();
    let staging_id = uuid::Uuid::new_v4();

    // 1. Incoming FileEvent::Staging from another member is ignored (never shown prematurely).
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            let state = ws.snapshot.as_mut().unwrap();
            state.channels[0].channel.text_only = true;
            state.unread = vec![TextState {
                channel: 1,
                oldest: 0,
                latest: 0,
                unread: 0,
            }];
            ws.selected = Some(1);
            ws.text_ready = Some(1);
            ws.files.policy = Some(Policy {
                enabled: true,
                channel: true,
                channel_media: Some(ChannelMedia {
                    images: true,
                    videos: true,
                    files: true,
                    ..Default::default()
                }),
                ..Default::default()
            });
            ws.file_event(FileEvent::Staging {
                card: Card {
                    file: Offer {
                        id: staging_id,
                        target: Target::Room(1),
                        route: Route::Upload,
                        name: "uploading.png".into(),
                        size: 4096,
                        sha256: "b".repeat(64),
                        caption: String::new(),
                        width: Some(200),
                        height: Some(200),
                    },
                    sender: "other".into(),
                    author: "Other".into(),
                    created: 100,
                    expires: 0,
                    unavailable: None,
                },
                cancel: false,
            });
            assert!(
                !ws.files.cards.contains_key(&staging_id),
                "staging event must not show premature card to other clients"
            );

            // 2. Published animated GIF decodes all 3 frames for inline chat preview & viewer.
            ws.files.sources.insert(gif_id, gif_path.clone());
            ws.file_event(FileEvent::Published(Card {
                file: Offer {
                    id: gif_id,
                    target: Target::Room(1),
                    route: Route::Upload,
                    name: "dance.gif".into(),
                    size: bytes.len() as u64,
                    sha256: sha256.clone(),
                    caption: String::new(),
                    width: Some(32),
                    height: Some(24),
                },
                sender: "me".into(),
                author: "我".into(),
                created: 101,
                expires: i64::MAX,
                unavailable: None,
            }));
            ws.preview_saved(w, cx);
            cx.notify();
        });
        w.render_frame(cx);
    });
    let start = Instant::now();
    loop {
        visual.run_until_parked();
        if visual.update(|w, cx| {
            w.render_frame(cx);
            model
                .read(cx)
                .files
                .previews
                .get(&gif_id)
                .is_some_and(|img| img.frame_count() == 3)
        }) {
            break;
        }
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "animated GIF preview did not decode all 3 frames"
        );
        std::thread::sleep(Duration::from_millis(15));
    }

    // Open animated GIF in MediaViewer: no duplicate close button, multi-frame render & rotation.
    visual.update(|w, cx| {
        w.render_frame(cx);
        w.click(("expand-image", 0usize), cx);
    });
    with_subwindow(visual, &model, &SubWindowKey::Media, |w, cx| {
        assert!(w.find("viewer-canvas").visible());
        assert!(w.try_find("media-close").is_none());
        w.click("media-rotate", cx);
        w.render_frame(cx);
        w.press("escape", cx);
    });

    // 3. Regular members do not see owner/admin-only file policy internals in Server Settings.
    visual.update(|_, cx| {
        model.update(cx, |ws, cx| {
            if let Some(s) = ws.snapshot.as_mut()
                && let Some(me) = s.members.iter_mut().find(|m| m.id == s.me)
            {
                me.role = Role::Member;
            }
            ws.open_server_settings(cx);
            cx.notify();
        });
    });
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        w.click(("srv-nav", 2usize), cx);
        w.render_frame(cx);
        assert!(w.try_find("inspect-files").is_none());
        assert!(w.try_find(("file-tab", 0usize)).is_none());
        assert!(w.try_find(("admin-file-tab", 0usize)).is_none());
        w.press("escape", cx);
    });

    // 4. Admins get read-only monitor access without owner-only stop/clean controls.
    visual.update(|_, cx| {
        model.update(cx, |ws, cx| {
            if let Some(s) = ws.snapshot.as_mut()
                && let Some(me) = s.members.iter_mut().find(|m| m.id == s.me)
            {
                me.role = Role::Admin;
            }
            ws.files.activity = Some(Activity::default());
            ws.open_server_settings(cx);
            cx.notify();
        });
    });
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        w.click(("srv-nav", 2usize), cx);
        w.render_frame(cx);
        assert!(w.find("inspect-files").visible());
        assert!(w.try_find("stop-files").is_none());
        w.click(("admin-file-tab", 1usize), cx);
        w.render_frame(cx);
        assert!(w.try_find("preview-clean").is_none());
        w.press("escape", cx);
    });
}

#[gpui_kit::test]
fn member_connection_info_tabs_and_fingerprint_visibility(cx: &mut TestAppContext) {
    use pigeon_protocol::{MemberConnectionInfo, MemberQuotaStats, TrafficStats};
    use std::time::Instant;

    let (model, visual, _dir, _rt) = client(cx);
    let owner_id = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string();
    let admin_id = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string();
    let member_id = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc".to_string();
    let guest_id = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd".to_string();

    let make_member = |id: &str, voice_id: u64, name: &str, role: Role| Member {
        id: id.into(),
        voice_id,
        name: name.into(),
        role,
        room: Some(1),
        server_muted: false,
        mic_muted: false,
        deafened: false,
        away: None,
        description: String::new(),
        avatar: None,
        voice_granted: false,
    };

    let sample_info = |target: &str, viewer_role: Role, target_role: Role, is_self: bool| {
        let can_fp = pigeon_protocol::can_view_fingerprint(viewer_role, target_role);
        let can_addr = pigeon_protocol::can_view_client_address(viewer_role, target_role, is_self);
        MemberConnectionInfo {
            member: target.into(),
            connected_secs: 5545, // 01:32:25
            idle_secs: 4883,      // 01:21:23
            ping_ms: 265.0,
            ping_jitter_ms: 151.7,
            client_address: can_addr.then(|| "117.182.23.85:4760".into()),
            identity_fingerprint: can_fp.then(|| target.into()),
            total: TrafficStats {
                loss_total_pct: 20.42,
                loss_in_pct: 1.51,
                loss_out_pct: 19.20,
                packets_in: 42_440,
                packets_out: 31_410,
                bytes_in: 8_147_435,
                bytes_out: 5_305_794,
                bps_in_1s: 182,
                bps_out_1s: 600,
                bps_in_1m: 85,
                bps_out_1m: 129,
            },
            speech: TrafficStats::default(),
            keepalive: TrafficStats::default(),
            control: TrafficStats::default(),
            file_bps_in: 0,
            file_bps_out: 0,
            quota: MemberQuotaStats {
                chat_burst_used: 1,
                chat_burst_limit: 10,
                history_pages_used: 2,
                history_pages_limit: 12,
                voice_pps_used: 0,
                voice_pps_limit: 65,
                voice_target_kbps: Some(28),
                chat_out_kbps: 256,
                file_enabled: true,
                file_up_kbps: 512,
                file_down_kbps: 1024,
                file_stored_bytes: 2 * 1024 * 1024,
                file_stored_limit_mib: 64,
                file_stored_count: 3,
                file_stored_count_limit: 50,
                file_bytes_in: 1024,
                file_bytes_out: 2048,
                current_mtu: 1200,
                cwnd: 14_720,
                congestion_events: 0,
            },
        }
    };

    visual.update(|_, cx| {
        model.update(cx, |ws, cx| {
            let state = ws.snapshot.as_mut().unwrap();
            state.me = owner_id.clone();
            state.members = vec![
                make_member(&owner_id, 1, "服主大人", Role::Owner),
                make_member(&admin_id, 2, "管理员甲", Role::Admin),
                make_member(&member_id, 3, "高人来了", Role::Member),
                make_member(&guest_id, 4, "路过访客", Role::Guest),
            ];
            ws.member_info.insert(
                member_id.clone(),
                (
                    sample_info(&member_id, Role::Owner, Role::Member, false),
                    Instant::now(),
                ),
            );
            ws.open_member_window(member_id.clone(), cx);
            cx.notify();
        });
    });

    // 1. Owner inspects Member: sees fingerprint, address, and can switch through all 5 tabs.
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::Member(member_id.clone()),
        |w, cx| {
            assert!(w.find("copy-member-fp").visible());
            assert!(w.find("copy-member-addr").visible());
            for tab in 0usize..5 {
                w.click(("member-stats-tab", tab), cx);
                w.render_frame(cx);
            }
            w.press("escape", cx);
        },
    );

    // 2. Admin inspects Owner: MUST NEVER see fingerprint OR owner address!
    visual.update(|_, cx| {
        model.update(cx, |ws, cx| {
            ws.snapshot.as_mut().unwrap().me = admin_id.clone();
            ws.member_info.insert(
                owner_id.clone(),
                (
                    sample_info(&owner_id, Role::Admin, Role::Owner, false),
                    Instant::now(),
                ),
            );
            ws.open_member_window(owner_id.clone(), cx);
            cx.notify();
        });
    });
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::Member(owner_id.clone()),
        |w, cx| {
            assert!(
                w.try_find("copy-member-fp").is_none(),
                "Admin must NEVER see Owner's identity fingerprint in UI"
            );
            assert!(w.try_find("copy-member-addr").is_none());
            w.press("escape", cx);
        },
    );

    // 3. Admin inspects Member: CAN see fingerprint and address.
    visual.update(|_, cx| {
        model.update(cx, |ws, cx| {
            ws.member_info.insert(
                member_id.clone(),
                (
                    sample_info(&member_id, Role::Admin, Role::Member, false),
                    Instant::now(),
                ),
            );
            ws.open_member_window(member_id.clone(), cx);
            cx.notify();
        });
    });
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::Member(member_id.clone()),
        |w, cx| {
            assert!(w.find("copy-member-fp").visible());
            assert!(w.find("copy-member-addr").visible());
            w.press("escape", cx);
        },
    );

    // 4. Member inspects self & Admin: NEVER sees fingerprint, sees own address only.
    visual.update(|_, cx| {
        model.update(cx, |ws, cx| {
            ws.snapshot.as_mut().unwrap().me = member_id.clone();
            ws.member_info.insert(
                member_id.clone(),
                (
                    sample_info(&member_id, Role::Member, Role::Member, true),
                    Instant::now(),
                ),
            );
            ws.open_member_window(member_id.clone(), cx);
            cx.notify();
        });
    });
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::Member(member_id.clone()),
        |w, cx| {
            assert!(
                w.try_find("copy-member-fp").is_none(),
                "Member must NEVER see identity fingerprint in member info"
            );
            assert!(w.find("copy-member-addr").visible());
            w.press("escape", cx);
        },
    );

    // 5. Guest inspects Member: NEVER sees fingerprint or peer address.
    visual.update(|_, cx| {
        model.update(cx, |ws, cx| {
            ws.snapshot.as_mut().unwrap().me = guest_id.clone();
            ws.member_info.insert(
                member_id.clone(),
                (
                    sample_info(&member_id, Role::Guest, Role::Member, false),
                    Instant::now(),
                ),
            );
            ws.open_member_window(member_id.clone(), cx);
            cx.notify();
        });
    });
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::Member(member_id.clone()),
        |w, cx| {
            assert!(w.try_find("copy-member-fp").is_none());
            assert!(w.try_find("copy-member-addr").is_none());
            w.press("escape", cx);
        },
    );
}

#[gpui_kit::test]
fn server_settings_manual_inputs_and_cross_field_validation(cx: &mut TestAppContext) {
    use pigeon_protocol::files::{ChannelMedia, Policy};

    let (model, visual, _dir, _rt) = client(cx);
    visual.update(|_, cx| {
        model.update(cx, |ws, cx| {
            let state = ws.snapshot.as_mut().unwrap();
            state.members[0].role = Role::Owner;
            state.history_days = 7;
            if let Some(tools) = state.tools.as_mut() {
                tools.channel_media = true;
            }
            ws.files.policy = Some(Policy {
                enabled: true,
                channel: true,
                channel_media: Some(ChannelMedia {
                    images: true,
                    videos: true,
                    files: true,
                    image_mib: 8,
                    video_mib: 32,
                    file_mib: 64,
                }),
                ..Default::default()
            });
            ws.open_server_settings(cx);
            cx.notify();
        });
    });

    let type_into = |visual: &mut VisualTestContext,
                     model: &Entity<Workspace>,
                     id: &'static str,
                     value: &str| {
        with_subwindow(visual, model, &SubWindowKey::ServerSettings, |w, cx| {
            w.click(id, cx);
            w.press("secondary-a", cx);
            w.input(value, cx);
            w.render_frame(cx);
        });
    };

    // 1. Messaging section uses manual numeric inputs with validation.
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        w.click(("srv-nav", 1usize), cx);
        w.render_frame(cx);
        assert!(w.try_find(("chat-step", 0usize)).is_none());
    });
    type_into(visual, &model, "chat-input-days", "999");
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        // Out of range (1..=90) must fail validation and block apply.
        assert!(model.read(cx).chat_edit.unwrap().validate().is_err());
        assert!(w.find("apply-chat").disabled().unwrap_or_default());
    });
    type_into(visual, &model, "chat-input-days", "30");
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, _| {
        assert!(w.find("apply-chat").disabled().unwrap_or_default())
    });
    type_into(visual, &model, "chat-input-days", "6");
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        assert_eq!(model.read(cx).chat_edit.unwrap().days, 6);
        assert!(model.read(cx).chat_edit.unwrap().validate().is_ok());
        assert!(!w.find("apply-chat").disabled().unwrap_or_default());
        w.scroll(
            "chat-input-days",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-600.))),
            cx,
        );
        w.render_frame(cx);
        w.click("reset-chat", cx);
        w.render_frame(cx);
        assert!(model.read(cx).chat_edit.is_none());

        // 2. Channel Media section: no +/- steppers, direct manual input for video = 300 MiB.
        w.click(("srv-nav", 2usize), cx);
        w.render_frame(cx);
        assert!(w.try_find("lim-inc-room.video_mib").is_none());
        assert!(w.try_find("lim-dec-room.video_mib").is_none());
    });

    type_into(visual, &model, "lim-input-room.video_mib", "abc");
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, _| {
        assert!(w.find("apply-files").disabled().unwrap_or_default());
    });

    type_into(visual, &model, "lim-input-room.video_mib", "300");
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        let draft = model.read(cx).files.edit.as_ref().unwrap();
        let rules = draft.channel_media.unwrap();
        assert_eq!(rules.video_mib, 300);
        assert_eq!(rules.file_mib, 64);
        // Video 300 MiB > general file 64 MiB -> MUST fail validation and disable apply!
        assert!(draft.validate().is_err());
        assert!(w.find("apply-files").disabled().unwrap_or_default());
        w.scroll(
            "lim-input-room.video_mib",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(-400.))),
            cx,
        );
        w.render_frame(cx);
    });

    // Raising general file limit to 300 MiB makes validation pass!
    type_into(visual, &model, "lim-input-room.file_mib", "300");
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        let draft = model.read(cx).files.edit.as_ref().unwrap();
        let rules = draft.channel_media.unwrap();
        assert_eq!(rules.video_mib, 300);
        assert_eq!(rules.file_mib, 300);
        assert!(draft.validate().is_ok());
        assert!(!w.find("apply-files").disabled().unwrap_or_default());

        // 3. Advanced Storage tab: store_mib > small_mib fails validation until small_mib is raised.
        w.scroll(
            "lim-input-room.file_mib",
            gpui_kit::ScrollDelta::Pixels(gpui_kit::point(px(0.), px(400.))),
            cx,
        );
        w.render_frame(cx);
        w.click("advanced-files", cx);
        w.render_frame(cx);
        w.click(("file-tab", 2usize), cx);
        w.render_frame(cx);
        assert!(w.try_find("lim-inc-store_mib").is_none());
    });

    type_into(visual, &model, "lim-input-store_mib", "64");
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        assert!(
            model
                .read(cx)
                .files
                .edit
                .as_ref()
                .unwrap()
                .validate()
                .is_err()
        );
        assert!(w.find("apply-files").disabled().unwrap_or_default());
    });

    type_into(visual, &model, "lim-input-small_mib", "64");
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        assert!(
            model
                .read(cx)
                .files
                .edit
                .as_ref()
                .unwrap()
                .validate()
                .is_ok()
        );
        assert!(!w.find("apply-files").disabled().unwrap_or_default());

        // Discarding restores live policy cleanly.
        w.click("discard-files", cx);
        w.render_frame(cx);
        assert!(model.read(cx).files.edit.is_none());
        w.press("escape", cx);
    });
}

#[gpui_kit::test]
fn voice_notices_member_click_dm_tray_setting_and_text_channel_unread_cues(
    cx: &mut TestAppContext,
) {
    use pigeon_protocol::{Presence, ServerFrame, TextState};

    let (model, visual, temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1200.), px(820.)));

    // 1. Left-clicking a member in the voice channel tree or voice roster opens DM (not Member subwindow).
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert!(model.read(cx).private_active.is_none());
        w.click("member-remote", cx);
        w.render_frame(cx);
        assert_eq!(model.read(cx).private_active.as_deref(), Some("remote"));
        assert!(
            !model
                .read(cx)
                .has_subwindow(&SubWindowKey::Member("remote".into()))
        );

        // Return to voice channel and click roster-member-remote -> also opens DM.
        model.update(cx, |this, cx| {
            this.private_active = None;
            this.selected = Some(1);
            this.show_members = true;
            cx.notify();
        });
        w.render_frame(cx);
        w.click("roster-member-remote", cx);
        w.render_frame(cx);
        assert_eq!(model.read(cx).private_active.as_deref(), Some("remote"));
        assert!(
            !model
                .read(cx)
                .has_subwindow(&SubWindowKey::Member("remote".into()))
        );
    });

    // 2. Voice channel enter/leave notices appear with HH:MM:SS timestamp inside voice channel,
    // including self enter/leave and client-retained history across leaving/rejoining;
    // server-only join/leave events outside the current voice channel do not appear.
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            this.private_active = None;
            this.selected = Some(1);
            // Server join/leave outside the current voice channel must be ignored.
            this.control(ServerFrame::Presence {
                event: Presence::ServerJoined,
                in_channel: false,
                member: Some("OutsiderJoin".into()),
            });
            this.control(ServerFrame::Presence {
                event: Presence::ServerLeft,
                in_channel: false,
                member: Some("OutsiderLeave".into()),
            });
            // Entering or leaving the current voice channel (including disconnecting while inside) is recorded.
            this.control(ServerFrame::Presence {
                event: Presence::ChannelJoined,
                in_channel: true,
                member: Some("Alice".into()),
            });
            this.control(ServerFrame::Presence {
                event: Presence::ChannelLeft,
                in_channel: true,
                member: Some("Bob".into()),
            });
            this.control(ServerFrame::Presence {
                event: Presence::ServerLeft,
                in_channel: true,
                member: Some("Carol".into()),
            });
            cx.notify();
        });
        w.render_frame(cx);
        let initial_notices = model.read(cx).voice_notices.clone();
        assert_eq!(initial_notices.len(), 3);
        let n1 = w.find(("voice-notice", initial_notices[0].id as usize));
        let n2 = w.find(("voice-notice", initial_notices[1].id as usize));
        let n3 = w.find(("voice-notice", initial_notices[2].id as usize));
        assert!(n1.visible());
        assert!(n2.visible());
        assert!(n3.visible());
        assert!(n1.label().is_some_and(|l| l.contains("Alice")
            && l.contains("进入了频道")
            && l.matches(':').count() >= 2));
        assert!(n2.label().is_some_and(|l| l.contains("Bob")
            && l.contains("离开了频道")
            && l.matches(':').count() >= 2));
        assert!(n3.label().is_some_and(|l| l.contains("Carol")
            && l.contains("离开了频道")
            && l.matches(':').count() >= 2));

        // Leaving the voice channel records self leaving and preserves local history on disk/memory,
        // while not recording remote notices while outside any voice channel.
        model.update(cx, |this, cx| {
            let mut left = this.snapshot.clone().unwrap();
            left.room = None;
            this.control(ServerFrame::Snapshot { state: left });
            this.control(ServerFrame::Presence {
                event: Presence::ChannelJoined,
                in_channel: true,
                member: Some("Charlie".into()),
            });
            cx.notify();
        });
        w.render_frame(cx);
        let after_leave = model.read(cx).voice_notices.clone();
        assert_eq!(after_leave.len(), 4);
        assert_eq!(after_leave[3].member, "Local");
        assert_eq!(
            after_leave[3].kind,
            crate::workspace::VoiceNoticeKind::LeftChannel
        );
        assert!(!after_leave.iter().any(|n| n.member == "Charlie"));

        // Rejoining voice channel 1 records self joining and still shows retained notices.
        model.update(cx, |this, cx| {
            let mut rejoined = this.snapshot.clone().unwrap();
            rejoined.room = Some(1);
            this.control(ServerFrame::Snapshot { state: rejoined });
            this.selected = Some(1);
            cx.notify();
        });
        w.render_frame(cx);
        let after_rejoin = model.read(cx).voice_notices.clone();
        assert_eq!(after_rejoin.len(), 5);
        assert_eq!(after_rejoin[4].member, "Local");
        assert_eq!(
            after_rejoin[4].kind,
            crate::workspace::VoiceNoticeKind::JoinedChannel
        );
        assert!(
            w.find(("voice-notice", after_rejoin[4].id as usize))
                .visible()
        );
    });

    // 2b. Offline roster displays relative last-seen times (minutes/hours/days up to 7d), hides >7d,
    // and allows Owner/Admin to moderate (SetRole/Mute/Ban) lower-role offline members.
    visual.update(|w, cx| {
        let now = chrono::Utc::now().timestamp();
        model.update(cx, |this, cx| {
            let state = this.snapshot.as_mut().unwrap();
            state.members[0].role = Role::Admin;
            state.chat.mail = true;
            state.channels[1].channel.text_only = true;
            let tools = state.tools.as_mut().unwrap();
            tools.mail_days = 7;
            tools.offline = vec![
                pigeon_protocol::OfflineMember {
                    id: "seen-min".into(),
                    name: "MinUser".into(),
                    last_seen: Some(now - 25 * 60),
                    role: Role::Member,
                    server_muted: false,
                },
                pigeon_protocol::OfflineMember {
                    id: "seen-hr".into(),
                    name: "HourUser".into(),
                    last_seen: Some(now - 5 * 3_600),
                    role: Role::Owner,
                    server_muted: false,
                },
                pigeon_protocol::OfflineMember {
                    id: "seen-day".into(),
                    name: "DayUser".into(),
                    last_seen: Some(now - 3 * 86_400),
                    role: Role::Guest,
                    server_muted: false,
                },
                pigeon_protocol::OfflineMember {
                    id: "seen-old".into(),
                    name: "OldUser".into(),
                    last_seen: Some(now - 8 * 86_400),
                    role: Role::Guest,
                    server_muted: false,
                },
            ];
            this.private_active = None;
            this.selected = Some(2);
            this.text_ready = Some(2);
            this.show_members = true;
            cx.notify();
        });
        w.render_frame(cx);
        assert_eq!(w.find("offline-seen-seen-min").label(), Some("25分钟前"));
        assert_eq!(w.find("offline-seen-seen-hr").label(), Some("5小时前"));
        assert_eq!(w.find("offline-seen-seen-day").label(), Some("3天前"));
        assert!(w.try_find("offline-seen-seen-old").is_none());

        // Right-clicking offline members in the right roster opens their context menu.
        w.right_click("offline-row-seen-min", cx);
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert!(w.find("popup-menu").visible());
        w.press("escape", cx);
        w.render_frame(cx);

        // Admin can open Ban moderation subwindow for offline Member, but NOT for offline Owner.
        model.update(cx, |this, cx| {
            assert!(this.can_manage_offline(&this.offline_member("seen-min").unwrap().clone()));
            assert!(!this.can_manage_offline(&this.offline_member("seen-hr").unwrap().clone()));
            this.open_moderation_window("seen-hr".into(), true, cx);
            assert!(!this.has_subwindow(&SubWindowKey::Moderate {
                member: "seen-hr".into(),
                ban: true,
            }));
            this.open_moderation_window("seen-min".into(), true, cx);
        });
    });
    visual.run_until_parked();
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::Moderate {
            member: "seen-min".into(),
            ban: true,
        },
        |w, cx| {
            w.render_frame(cx);
            assert!(w.find("confirm-member-moderation").visible());
        },
    );
    visual.update(|_, cx| {
        model.update(cx, |this, cx| {
            this.close_subwindow(
                &SubWindowKey::Moderate {
                    member: "seen-min".into(),
                    ban: true,
                },
                cx,
            );
        });
    });

    // 3. Text channel unread pill stays visible on the right even when a DM is open, and new channel sound setting exists.
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            let state = this.snapshot.as_mut().unwrap();
            state.channels[1].channel.text_only = true;
            this.selected = Some(2);
            this.text_ready = Some(2);
            this.private_active = Some("remote".into());
            this.control(ServerFrame::TextState {
                state: TextState {
                    channel: 2,
                    oldest: 1,
                    latest: 3,
                    unread: 3,
                },
            });
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find(("room-unread", 2usize)).visible());
        assert!(
            model
                .read(cx)
                .profile
                .preferences
                .notifications
                .channel_messages
        );
    });

    // 4. Close-to-tray defaults to enabled and can be toggled and persisted in Settings -> Appearance.
    visual.update(|w, cx| {
        assert!(model.read(cx).profile.preferences.close_to_tray);
        assert!(model.read(cx).should_hide_on_close());
        w.click("dock-settings", cx);
        w.click(("settings-page", SettingsPage::Notifications as usize), cx);
        w.render_frame(cx);
        assert!(w.find("sounds-channel-messages").visible());
        w.click("sounds-channel-messages", cx);
        assert!(
            !model
                .read(cx)
                .profile
                .preferences
                .notifications
                .channel_messages
        );

        w.click(("settings-page", SettingsPage::Appearance as usize), cx);
        w.render_frame(cx);
        assert!(w.find("close-to-tray").visible());
        w.click("close-to-tray", cx);
        assert!(!model.read(cx).profile.preferences.close_to_tray);
        assert!(!model.read(cx).should_hide_on_close());
    });
    let saved = ProfileStore::open(temp.path().into())
        .unwrap()
        .profile()
        .unwrap();
    assert!(!saved.preferences.close_to_tray);
    assert!(!saved.preferences.notifications.channel_messages);
}

#[gpui_kit::test]
fn clipboard_bmp_paste_stages_directly_and_batch_limit_is_nine(cx: &mut TestAppContext) {
    use gpui_kit::{ClipboardItem, Image, ImageFormat};
    use pigeon_protocol::files::{ChannelMedia, Policy};

    let (model, visual, temp, _runtime) = client(cx);
    visual.executor().allow_parking();
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            let state = this.snapshot.as_mut().unwrap();
            state.files = Some(vec!["local".into(), "remote".into()]);
            state.members[0].role = Role::Member;
            state.channels[1].channel.text_only = true;
            state.channels[1].can_chat = true;
            this.selected = Some(2);
            this.text_ready = Some(2);
            this.private_active = None;
            this.files.policy = Some(Policy {
                enabled: true,
                channel: true,
                store: true,
                channel_media: Some(ChannelMedia {
                    images: true,
                    videos: true,
                    files: true,
                    ..Default::default()
                }),
                ..Default::default()
            });
            cx.notify();
        });
        w.render_frame(cx);

        // 1. Pasting a Windows BMP screenshot from the clipboard stages directly as a PNG draft.
        let mut bmp = Vec::new();
        let img = image::RgbaImage::from_pixel(12, 10, image::Rgba([45, 130, 240, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut bmp), image::ImageFormat::Bmp)
            .unwrap();
        let clip = Image::from_bytes(ImageFormat::Bmp, bmp);
        cx.write_to_clipboard(ClipboardItem::new_image(&clip));
        let handled = model.update(cx, |this, cx| this.paste_files(w, cx));
        assert!(handled);
    });
    for _ in 0..40 {
        visual.run_until_parked();
        let done = visual.update(|_, cx| {
            let ws = model.read(cx);
            ws.files.busy == 0 && !ws.files.drafts.is_empty()
        });
        if done {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    visual.update(|w, cx| {
        let ws = model.read(cx);
        assert_eq!(
            ws.files.drafts.len(),
            1,
            "busy={}, problem={:?}, notice={:?}",
            ws.files.busy,
            ws.files.problem,
            ws.notice
        );
        assert!(ws.files.drafts[0].file.name.ends_with(".png"));
        assert!(ws.notice.is_none());

        // 2. Adding 8 more files reaches the 9-file cap cleanly; a 10th file is rejected.
        let mut eight = Vec::new();
        for idx in 0..8 {
            let path = temp.path().join(format!("clip-{idx}.txt"));
            std::fs::write(&path, format!("hello-{idx}")).unwrap();
            eight.push(path);
        }
        model.update(cx, |this, cx| this.stage_files(eight, None, w, cx));
    });
    for _ in 0..40 {
        visual.run_until_parked();
        let done = visual.update(|_, cx| {
            let ws = model.read(cx);
            ws.files.busy == 0 && ws.files.drafts.len() == 9
        });
        if done {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    visual.update(|w, cx| {
        assert_eq!(model.read(cx).files.drafts.len(), 9);
        let tenth = temp.path().join("clip-10.txt");
        std::fs::write(&tenth, "overflow").unwrap();
        model.update(cx, |this, cx| this.stage_files(vec![tenth], None, w, cx));
        let ws = model.read(cx);
        assert_eq!(ws.files.drafts.len(), 9);
        assert!(ws.notice.as_deref().is_some_and(|n| n.contains('9')));
    });
}

#[gpui_kit::test]
fn chat_features_long_roster_search_recent_and_channel_changes(cx: &mut TestAppContext) {
    use gpui_kit::Focusable;
    let (model, visual, _dir, _rt) = client(cx);
    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            motion_chat(ws);
            let state = ws.snapshot.as_mut().unwrap();
            state.room = Some(2);
            for i in 0..42 {
                let mut m = state.members[1].clone();
                m.id = format!("member-{i:02}");
                m.name = format!("小队{i:02}");
                state.members.push(m);
            }
            let mut msg = motion_post(31);
            msg.sender = "local".into();
            msg.name = "Local".into();
            msg.text = "@小队39 你好".into();
            ws.control(pigeon_protocol::ServerFrame::Message { message: msg });
            cx.notify();
        });
        w.render_frame(cx);
        let input = model.read(cx).fields.compose.clone();
        input.read(cx).focus_handle(cx).focus(w, cx);
        w.input("@", cx);
        w.render_frame(cx);
        w.press("tab", cx);
        w.render_frame(cx);
        assert_eq!(input.read(cx).value().as_ref(), "@小队39 ");
        w.input("@", cx);
        w.render_frame(cx);
        w.press("up", cx);
        w.render_frame(cx);
        assert!(w.find(("mention-choice", 42usize)).visible());
        w.press("enter", cx);
        w.render_frame(cx);
        assert_eq!(input.read(cx).value().as_ref(), "@小队39 @小队41 ");
        w.input("@队28", cx);
        w.render_frame(cx);
        w.press("enter", cx);
        w.render_frame(cx);
        assert_eq!(input.read(cx).value().as_ref(), "@小队39 @小队41 @小队28 ");
        w.input("@", cx);
        w.render_frame(cx);
        w.press("shift-enter", cx);
        w.render_frame(cx);
        assert!(input.read(cx).value().ends_with("@\n"));
        w.input("@", cx);
        w.render_frame(cx);
        model.update(cx, |ws, cx| {
            ws.select_channel(2, w, cx);
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.try_find("mention-picker").is_none());
        input.read(cx).focus_handle(cx).focus(w, cx);
        w.input("@", cx);
        w.render_frame(cx);
        assert!(w.try_find("mention-picker").is_none());
    });
}

#[gpui_kit::test]
fn chat_features_voice_links_use_the_same_browser_action(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, point};
    let (model, visual, _dir, _rt) = client(cx);
    visual.simulate_resize(size(px(980.), px(680.)));
    let hit = visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            let mut msg = motion_post(1);
            msg.text = "www.example.com/go，稍后见。".into();
            ws.messages.entry(1).or_default().insert(1, msg);
            cx.notify();
        });
        w.render_frame(cx);
        let bounds = w.find(("channel-text", 1usize)).bounds();
        point(bounds.left() + px(27.), bounds.top() + px(10.))
    });
    visual.simulate_mouse_down(hit, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_up(hit, MouseButton::Left, Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        visual.opened_url().as_deref(),
        Some("https://www.example.com/go")
    );
}

#[gpui_kit::test]
fn join_form_uses_default_port_and_keeps_secrets_scoped_to_endpoint(cx: &mut TestAppContext) {
    use gpui_kit::Focusable;
    let (model, visual, _dir, _rt) = client(cx);
    visual.simulate_resize(size(px(1120.), px(690.)));
    // GPUI dispatches field blur only while the test window is active.
    visual.update(|w, _| w.activate_window());
    visual.run_until_parked();
    let (password, invite, port, address) = visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.profile.preferences.page_animations = false;
            ws.disconnect(w, cx);
            ws.server_passwords
                .insert("127.0.0.1:32579".into(), "default-only".into());
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find("connect").visible());
        assert!(w.find("clear-connect-saved-password").visible());
        assert!(w.try_find("join-port").is_none());
        assert_eq!(model.read(cx).join_address(cx).unwrap(), "127.0.0.1:32579");
        w.click("join-advanced", cx);
        w.render_frame(cx);
        assert!(w.find("join-port").visible());
        let fields = &model.read(cx).fields;
        let (password, invite, port, address) = (
            fields.connect_password.clone(),
            fields.connect_invite.clone(),
            fields.port.clone(),
            fields.address.clone(),
        );
        set(&password, "private", w, cx);
        set(&invite, "A1b2C3d4E5f6G7h8", w, cx);
        port.read(cx).focus_handle(cx).focus(w, cx);
        w.input("41777", cx);
        (password, invite, port, address)
    });
    visual.update(|w, cx| {
        assert_eq!(port.read(cx).value().as_str(), "41777");
        w.render_frame(cx);
        assert!(password.read(cx).value().is_empty() && invite.read(cx).value().is_empty());
        assert!(w.try_find("clear-connect-saved-password").is_none());
        assert_eq!(model.read(cx).join_address(cx).unwrap(), "127.0.0.1:41777");
        w.click("reset-join-port", cx);
        w.render_frame(cx);
        assert!(port.read(cx).value().is_empty());
        assert!(w.find("clear-connect-saved-password").visible());
        port.read(cx).focus_handle(cx).focus(w, cx);
        w.input("65536", cx);
    });
    visual.update(|w, cx| {
        w.render_frame(cx);
        w.click("connect", cx);
        assert!(!model.read(cx).has_link());
        assert!(model.read(cx).join_address(cx).is_err());
        w.click("join-advanced", cx);
        w.render_frame(cx);
        set(&invite, "A1b2C3d4E5f6G7h8", w, cx);
        address.read(cx).focus_handle(cx).focus(w, cx);
        w.press("secondary-a", cx);
        w.input("wss://chat.example.org:8443/pigeonchat", cx);
    });
    visual.update(|w, cx| {
        w.render_frame(cx);
        invite.read(cx).focus_handle(cx).focus(w, cx);
        w.render_frame(cx);
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert!(invite.read(cx).value().is_empty());
        assert_eq!(address.read(cx).value().as_str(), "wss://chat.example.org");
        assert_eq!(port.read(cx).value().as_str(), "8443");
        assert_eq!(
            model.read(cx).join_address(cx).unwrap(),
            "wss://chat.example.org:8443"
        );
        address.read(cx).focus_handle(cx).focus(w, cx);
        w.press("secondary-a", cx);
        w.input("new.example.org", cx);
    });
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(
            model.read(cx).join_address(cx).unwrap(),
            "new.example.org:32579"
        );
    });
}

#[gpui_kit::test]
fn join_form_keeps_primary_action_visible_and_separates_trust_step(cx: &mut TestAppContext) {
    let (model, visual, _dir, _rt) = client(cx);
    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.profile.preferences.page_animations = false;
            ws.profile.preferences.sidebar_width = 420;
            ws.disconnect(w, cx);
            set(&ws.fields.connect_invite, "bad", w, cx);
            cx.notify();
        });
        w.render_frame(cx);
        let action = w.find("connect").bounds();
        assert!(action.bottom() <= w.viewport_size().height, "{action:?}");
        assert!(action.right() <= w.viewport_size().width, "{action:?}");
        w.click("connect", cx);
        assert!(!model.read(cx).has_link());
        model.update(cx, |ws, cx| {
            ws.connection = Connection::Trust("B1".repeat(32));
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.try_find("connect").is_none());
        assert!(w.find("trust").visible());
        w.click("cancel-connection", cx);
        w.render_frame(cx);
        assert!(matches!(model.read(cx).connection, Connection::Idle));
        assert!(w.find("connect").visible());
        assert!(
            model
                .read(cx)
                .fields
                .connect_invite
                .read(cx)
                .value()
                .is_empty()
        );
    });
}

#[gpui_kit::test]
fn join_form_invitation_survives_the_fingerprint_step(cx: &mut TestAppContext) {
    use pigeon_protocol::{Command, ServerFrame};
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };
    let (model, visual, dir, rt) = client(cx);
    let _entry = rt.enter();
    let server = Arc::new(
        pigeon_server::Server::open(
            &dir.path().join("invite-server"),
            "127.0.0.1:0".parse().unwrap(),
        )
        .unwrap(),
    );
    let address = server.local_addr().unwrap();
    let worker = server.clone();
    let serve = rt.spawn(async move { worker.serve().await });
    let code = rt
        .block_on(tokio::time::timeout(Duration::from_secs(8), async {
            let (mut owner, _) = pigeon_client::Peer::connect(
                &address.to_string(),
                "Owner",
                &Identity::generate().unwrap(),
                Some(&server.fingerprint),
            )
            .await
            .unwrap();
            for command in [
                Command::ClaimOwner {
                    token: server.owner_token.clone().unwrap(),
                },
                Command::SetInviteOnly { enabled: true },
                Command::CreateInvites {
                    count: 1,
                    valid_minutes: 60,
                },
            ] {
                owner.request(uuid::Uuid::new_v4(), command).await.unwrap();
            }
            loop {
                match owner.receive().await.unwrap() {
                    ServerFrame::InvitesCreated { mut codes, .. } => break codes.pop().unwrap(),
                    ServerFrame::Result {
                        error: Some(error), ..
                    } => panic!("{error}"),
                    _ => {}
                }
            }
        }))
        .unwrap();
    visual.simulate_resize(size(px(1120.), px(690.)));
    visual.update(|window, cx| {
        model.update(cx, |ws, cx| {
            ws.profile.preferences.page_animations = false;
            ws.disconnect(window, cx);
            ws.profile.pins.clear();
            set(&ws.fields.address, "127.0.0.1", window, cx);
            set(&ws.fields.port, &address.port().to_string(), window, cx);
            set(&ws.fields.connect_invite, "BADC0deBADC0de00", window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("invite-reveal", cx);
        window.click("connect", cx);
        window.render_frame(cx);
        assert!(window.find("connect").disabled().unwrap_or(false));
        assert!(
            model
                .read(cx)
                .fields
                .connect_invite
                .read(cx)
                .value()
                .is_empty()
        );
    });
    let until = Instant::now() + Duration::from_secs(12);
    let mut corrected = false;
    loop {
        visual.executor().advance_clock(Duration::from_millis(65));
        visual.run_until_parked();
        let online = visual.update(|window, cx| {
            match &model.read(cx).connection {
                Connection::Trust(pin) => {
                    assert_eq!(pin, &server.fingerprint);
                    window.render_frame(cx);
                    window.click("trust", cx);
                }
                Connection::Failed(error) if !corrected && error.contains("邀请码") => {
                    let input = model.read(cx).fields.connect_invite.clone();
                    assert_eq!(input.read(cx).value().as_str(), "BADC0deBADC0de00");
                    assert!(!input.read(cx).presentation().is_masked());
                    set(&input, &code, window, cx);
                    corrected = true;
                    window.render_frame(cx);
                    window.click("connect", cx);
                }
                Connection::Failed(error) => panic!("{error}"),
                _ => {}
            }
            model.read(cx).snapshot.is_some()
        });
        if online {
            break;
        }
        assert!(
            Instant::now() < until,
            "timed out joining an invite-only server"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    visual.update(|_, cx| {
        let ws = model.read(cx);
        assert!(corrected);
        assert_eq!(ws.profile.address, address.to_string());
        assert_eq!(ws.profile.pins[&ws.profile.address], server.fingerprint);
        assert!(ws.snapshot.as_ref().unwrap().access.invite_only);
    });
    assert!(
        !std::fs::read_to_string(dir.path().join("profile.json"))
            .unwrap()
            .contains(&code)
    );
    rt.block_on(server.shutdown());
    rt.block_on(serve).unwrap();
}

#[gpui_kit::test]
fn report_form_errors_stay_local_and_do_not_export_on_mismatch(cx: &mut TestAppContext) {
    use gpui_kit::Focusable;
    let (model, visual, dir, _rt) = client(cx);
    let path = dir.path().join("mismatched.pcid");
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.disconnect(w, cx);
            let unread = ws.center.unread;
            set(&ws.fields.address, "", w, cx);
            ws.connect_fields(w, cx);
            assert!(ws.connect_error.is_some());
            assert!(ws.fields.address.read(cx).focus_handle(cx).is_focused(w));
            set(&ws.fields.address, "127.0.0.1:49000", w, cx);
            set(&ws.fields.port, "99999", w, cx);
            ws.connect_fields(w, cx);
            assert!(ws.connect_error.is_some() && ws.join_advanced && !ws.has_link());
            set(&ws.fields.backup, &path.to_string_lossy(), w, cx);
            set(&ws.fields.password, "correct horse battery", w, cx);
            set(
                &ws.fields.confirm_password,
                "correct horse batteries",
                w,
                cx,
            );
            ws.backup(false, w, cx);
            assert!(ws.backup_error.is_some());
            assert!(
                ws.fields
                    .confirm_password
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(w)
            );
            assert!(!ws.backup_busy && !path.exists());
            ws.clear_backup_secrets(w, cx);
            assert!(
                ws.fields.password.read(cx).value().is_empty()
                    && ws.fields.confirm_password.read(cx).value().is_empty()
            );
            assert_eq!(ws.center.unread, unread);
        })
    });
}

#[gpui_kit::test]
fn accent_presets_hex_sliders_and_reset_share_one_profile_color(cx: &mut TestAppContext) {
    use crate::appearance::{fill, on_fill, packed, rgb};
    use gpui_kit::{Focusable, MouseButton, component::Theme, point};
    let (model, visual, dir, _runtime) = client(cx);
    let store = ProfileStore::open(dir.path().to_owned()).unwrap();
    let saved = || store.profile().unwrap().preferences.accent_color;
    visual.simulate_resize(size(px(1130.), px(740.)));
    visual.update(|w, _| w.activate_window());
    visual.run_until_parked();
    let hex = visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.open_settings(SettingsPage::Appearance);
            cx.notify();
        });
        w.render_frame(cx);
        motion_frame(w, cx, 260);
        assert!(w.try_find("accent-hex").is_none());
        w.click(("accent-preset", 1usize), cx);
        w.render_frame(cx);
        assert_eq!(saved(), Some(0x5865f2));
        assert_eq!(packed(fill()), 0x5865f2);
        assert_eq!(packed(Theme::global(cx).button_primary.to_rgb()), 0x5865f2);
        w.click("accent-custom", cx);
        w.render_frame(cx);
        motion_frame(w, cx, 270);
        assert!(w.find("accent-hex").visible());
        let field = model.read(cx).settings.accent.hex.clone();
        assert_eq!(field.read(cx).value().as_str(), "#5865F2");
        field.read(cx).focus_handle(cx).focus(w, cx);
        w.press("secondary-a", cx);
        w.input("bad-input", cx);
        field
    });
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(saved(), Some(0x5865f2));
        w.press("secondary-a", cx);
        w.input("fFef2a", cx);
    });
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(saved(), Some(0xffef2a));
        assert_eq!(packed(fill()), 0xffef2a);
        assert_eq!(packed(on_fill()), 0);
        let light_link = rgb(crate::view::BLUE);
        w.click(("theme", 2usize), cx);
        w.render_frame(cx);
        assert_eq!(saved(), Some(0xffef2a));
        assert_ne!(light_link, rgb(crate::view::BLUE));
        assert_eq!(packed(Theme::global(cx).button_primary.to_rgb()), 0xffef2a);
        hex.read(cx).focus_handle(cx).focus(w, cx);
        w.press("secondary-a", cx);
        w.input("#f00", cx);
        w.press("enter", cx);
    });
    let bar = visual.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(saved(), Some(0xff0000));
        assert_eq!(hex.read(cx).value().as_str(), "#FF0000");
        assert_eq!(
            model.read(cx).settings.accent.sliders[0]
                .read(cx)
                .value()
                .start(),
            0.
        );
        w.find(("accent-slider", 0usize)).bounds()
    });
    let pos = |v| point(bar.left() + bar.size.width * v, bar.center().y);
    visual.simulate_mouse_down(pos(0.25), MouseButton::Left, Default::default());
    visual.simulate_mouse_move(pos(0.36), Some(MouseButton::Left), Default::default());
    visual.run_until_parked();
    visual.simulate_mouse_move(pos(0.5), Some(MouseButton::Left), Default::default());
    visual.run_until_parked();
    assert_eq!(saved(), Some(0xff0000));
    visual.update(|_, cx| {
        assert_eq!(packed(fill()), 0x00ffff);
        assert_eq!(hex.read(cx).value().as_str(), "#00FFFF");
    });
    visual.simulate_mouse_up(pos(0.5), MouseButton::Left, Default::default());
    visual.run_until_parked();
    assert_eq!(saved(), Some(0x00ffff));
    visual.update(|w, cx| {
        w.render_frame(cx);
        w.click("accent-copy", cx);
        assert_eq!(
            cx.read_from_clipboard().unwrap().text().as_deref(),
            Some("#00FFFF")
        );
        w.click("accent-reset", cx);
        assert_eq!(saved(), None);
        assert_eq!(packed(fill()), 0x99baff);
        w.click(("theme", 1usize), cx);
        assert_eq!(packed(fill()), crate::view::BLUE);
        assert_eq!(hex.read(cx).value().as_str(), "#235FCE");
    });
}

#[gpui_kit::test]
fn advanced_accent_scopes_overrides_and_resets_to_the_active_mode(cx: &mut TestAppContext) {
    use crate::appearance::{self, ColorRole as Tone, packed};
    use gpui_kit::{Focusable, component::Theme};
    let (model, visual, dir, _rt) = client(cx);
    visual.simulate_resize(size(px(1190.), px(870.)));
    visual.update(|w, _| w.activate_window());
    visual.run_until_parked();
    let store = ProfileStore::open(dir.path().to_owned()).unwrap();
    let hex = visual.update(|_, cx| model.read(cx).settings.accent.hex.clone());
    let enter = |value: &str, w: &mut gpui_kit::Window, cx: &mut gpui_kit::App| {
        hex.read(cx).focus_handle(cx).focus(w, cx);
        w.press("secondary-a", cx);
        w.input(value, cx);
    };
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.open_settings(SettingsPage::Appearance);
            cx.notify();
        });
        w.render_frame(cx);
        motion_frame(w, cx, 260);
        w.click(("theme", 1usize), cx);
        w.click("accent-advanced", cx);
        w.render_frame(cx);
        motion_frame(w, cx, 260);
        assert!(w.find("accent-hex").visible());
        enter("#FFB511", w, cx);
    });
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(packed(Tone::Button.color()), 0xffb511);
        assert_eq!(packed(Theme::global(cx).button_primary.to_rgb()), 0xffb511);
        w.click(("accent-preset", 2usize), cx);
        w.render_frame(cx);
        assert_eq!(packed(appearance::fill()), 0x9254de);
        assert_eq!(packed(Tone::Button.color()), 0xffb511);
        assert_eq!(hex.read(cx).value().as_str(), "#FFB511");
        w.click(("color-group", 2usize), cx);
        w.render_frame(cx);
        enter("#0C0E12", w, cx);
    });
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert_eq!(packed(Tone::Chat.color()), 0x0c0e12);
        assert!(!Tone::Text.contrast_warning());
        w.click(("color-role", Tone::Text as usize), cx);
        w.render_frame(cx);
        enter("#0C0E12", w, cx);
    });
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert!(Tone::Text.contrast_warning());
        w.click("accent-follow", cx);
        w.render_frame(cx);
        assert!(!Tone::Text.custom() && !Tone::Text.contrast_warning());
        w.click(("theme", 2usize), cx);
        w.render_frame(cx);
        assert!(!Tone::Chat.custom() && !Tone::Button.custom());
        assert_eq!(packed(Tone::Button.color()), 0x9254de);
        assert_eq!(hex.read(cx).value().as_str(), "#F2F3F5");
        enter("#C0FFEE", w, cx);
    });
    visual.update(|w, cx| {
        w.render_frame(cx);
        let saved = store.profile().unwrap().preferences;
        assert_eq!(saved.light_colors.len(), 2);
        assert_eq!(saved.dark_colors[Tone::Text.key()], 0xc0ffee);
        appearance::apply(&saved, cx);
        assert_eq!(packed(Tone::Text.color()), 0xc0ffee);
        w.click("accent-reset-mode", cx);
        w.render_frame(cx);
        assert!(Tone::Text.custom());
        w.click("accent-reset-mode", cx);
        w.render_frame(cx);
        let saved = store.profile().unwrap().preferences;
        assert!(saved.dark_colors.is_empty());
        assert_eq!(saved.light_colors.len(), 2);
        assert_eq!(saved.accent_color, Some(0x9254de));
        w.click(("theme", 1usize), cx);
        assert_eq!(packed(Tone::Chat.color()), 0x0c0e12);
        assert_eq!(packed(Tone::Button.color()), 0xffb511);
        w.click("accent-custom", cx);
        w.render_frame(cx);
        assert_eq!(hex.read(cx).value().as_str(), "#9254DE");
        assert!(w.try_find("accent-reset-mode").is_none());
    });
}

#[gpui_kit::test]
fn accent_picker_fits_the_minimum_width_in_both_languages(cx: &mut TestAppContext) {
    let (model, visual, _dir, _runtime) = client(cx);
    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.open_settings(SettingsPage::Appearance);
            ws.profile.preferences.sidebar_width = 420;
            cx.notify();
        });
        w.render_frame(cx);
        w.click("accent-custom", cx);
        for language in [
            pigeon_client::Language::SimplifiedChinese,
            pigeon_client::Language::English,
        ] {
            crate::i18n::apply(language);
            w.render_frame(cx);
            for id in ["accent-custom", "accent-reset", "accent-hex", "accent-copy"] {
                let area = w.find(id).bounds();
                assert!(area.right() <= w.viewport_size().width, "{id}: {area:?}");
            }
            for i in 0..3usize {
                let slider = w.find(("accent-slider", i)).bounds();
                assert!(slider.size.width > px(80.), "{slider:?}");
                assert!(slider.right() < w.viewport_size().width);
            }
        }
        crate::i18n::apply(pigeon_client::Language::SimplifiedChinese);
    });
}

#[gpui_kit::test]
fn report_voice_bindings_theme_and_conflicts(cx: &mut TestAppContext) {
    let (model, visual, dir, _rt) = client(cx);
    visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            ws.profile.preferences.page_animations = false;
            ws.open_settings(SettingsPage::Hotkeys);
            ws.bind_voice(0, 5);
            ws.bind_voice(1, 6);
            ws.bind_voice(2, 0);
            ws.bind_voice(3, 6);
            assert_eq!(ws.bindings(), [5, 6, 0, 0x344]);
            assert_eq!(crate::workspace::key_name(0x344), "Ctrl + Shift + D");
            ws.bind_voice(3, 0x142);
            cx.notify();
        });
        w.render_frame(cx);
        assert!(w.find(("record", 0usize)).visible());
        w.click(("record", 0usize), cx);
        w.render_frame(cx);
        w.click(("quick-key", 20usize), cx);
        assert_eq!(model.read(cx).bindings()[0], 20);
        model.update(cx, |ws, cx| {
            ws.open_settings(SettingsPage::Appearance);
            cx.notify();
        });
        w.render_frame(cx);
        w.click(("theme", 2usize), cx);
        w.render_frame(cx);
        assert_eq!(
            crate::appearance::rgb(crate::view::PAPER),
            gpui_kit::rgb(0x313338)
        );
        let saved = pigeon_client::ProfileStore::open(dir.path().to_owned())
            .unwrap()
            .profile()
            .unwrap();
        assert_eq!(
            saved.preferences.appearance,
            pigeon_client::Appearance::Dark
        );
        assert_eq!(saved.preferences.whisper_key, Some(6));
        assert_eq!(saved.preferences.deafen_key, 0x142);
        assert_eq!(saved.ptt_key, Some(20));
        w.click(("theme", 1usize), cx);
        assert_eq!(
            crate::appearance::rgb(crate::view::PAPER),
            gpui_kit::rgb(crate::view::PAPER)
        );
    });
}

#[gpui_kit::test]
fn bot_controls_are_available_in_settings(cx: &mut TestAppContext) {
    let (model, visual, _temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(690.)));
    visual.update(|window, cx| {
        window.render_frame(cx);
        window.click("dock-settings", cx);
        window.click(("settings-page", SettingsPage::Bots as usize), cx);
        model.update(cx, |ws, cx| {
            use pigeon_protocol::bot::{ALL, Notice, Policy};
            let s = ws.snapshot.as_mut().unwrap();
            s.members.iter_mut().find(|m| m.id == s.me).unwrap().role = Role::Owner;
            ws.handle_bot(Notice::Status {
                policy: Policy {
                    enabled: true,
                    members: true,
                    capabilities: ALL,
                },
                binding: None,
                online: false,
                audit: vec![],
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("bot-refresh").visible());
        window.click(("bot-presets", 1usize), cx);
        assert_eq!(
            model.read(cx).bot.grant.capabilities,
            pigeon_protocol::bot::HISTORY
        );
    });
}

#[gpui_kit::test]
fn text_scrollbar_drag_triggers_history_once_near_top(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseButton, point};
    let (model, visual, _dir, _runtime) = client(cx);
    visual.simulate_resize(size(px(1080.), px(720.)));
    let scroll = visual.update(|w, cx| {
        model.update(cx, |ws, cx| {
            motion_chat(ws);
            ws.profile.preferences.page_animations = false;
            ws.history_more.insert(1, true);
            cx.notify();
        });
        w.render_frame(cx);
        motion_frame(w, cx, 30);
        assert!(w.try_find("older").is_none());
        assert!(model.read(cx).cache.approached.is_none());
        model.read(cx).scroll.clone()
    });
    let bounds = scroll.bounds();
    let start = point(bounds.right() - px(5.), bounds.bottom() - px(16.));
    let end = point(start.x, bounds.top() + px(2.));
    visual.simulate_mouse_move(start, None, Modifiers::default());
    visual.update(|w, cx| motion_frame(w, cx, 32));
    visual.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    visual.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::default());
    visual.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    visual.update(|w, cx| {
        motion_frame(w, cx, 35);
        motion_frame(w, cx, 40);
        assert!(
            crate::scrolling::near_history_start(&scroll),
            "offset {:?} / {:?}",
            scroll.offset(),
            scroll.max_offset()
        );
        assert_eq!(model.read(cx).cache.approached, Some((1, 1)));
        motion_frame(w, cx, 35);
        assert_eq!(model.read(cx).cache.approached, Some((1, 1)));
        scroll.set_offset(point(px(0.), -scroll.max_offset().y));
        w.render_frame(cx);
        motion_frame(w, cx, 40);
        assert!(model.read(cx).cache.approached.is_none());
    });
}

#[gpui_kit::test]
fn sound_pack_import_preview_fallback_and_reset(cx: &mut TestAppContext) {
    use pigeon_audio::Sound;
    use std::io::Write as _;
    use zip::{ZipWriter, write::SimpleFileOptions};

    let mut wav = std::io::Cursor::new(vec![]);
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::new(&mut wav, spec).unwrap();
    for _ in 0..960 {
        writer.write_sample(10_000i16).unwrap();
    }
    writer.finalize().unwrap();
    let wav_bytes = wav.into_inner();
    let mut z = ZipWriter::new(std::io::Cursor::new(vec![]));
    let opts = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    z.start_file("manifest.json", opts).unwrap();
    z.write_all(
        br#"{"version":1,"name":"Custom Pack","sounds":{"mention":"a.wav","mic_off":"a.wav","channel_joined":"a.wav","peer_channel_joined":"a.wav","output_test":"a.wav"}}"#,
    )
    .unwrap();
    z.start_file("a.wav", opts).unwrap();
    z.write_all(&wav_bytes).unwrap();
    let custom_pack = z.finish().unwrap().into_inner();

    let (model, visual, temp, _runtime) = client(cx);
    let source = temp.path().join("custom.pcsound");
    std::fs::write(&source, &custom_pack).unwrap();
    let second = temp.path().join("from-friend.pcsound");
    std::fs::write(
        &second,
        include_bytes!("../../../docs/examples/SoftClick.pcsound"),
    )
    .unwrap();

    visual.simulate_resize(size(px(1100.), px(1200.)));
    visual.update(|w, cx| {
        w.render_frame(cx);
        w.click("dock-settings", cx);
        w.click(("settings-page", SettingsPage::Notifications as usize), cx);
        assert!(
            w.find("import-sound-pack").bounds().left()
                >= w.find("sounds-enabled").bounds().right()
        );
        // All 18 sounds have matching preview controls; 17 event sounds have 1-to-1 switches.
        for sound in Sound::ALL {
            assert!(w.find(("preview-sound", sound.index())).visible());
            assert!(w.try_find(("sound-fallback", sound.index())).is_none());
        }
        for switch_id in [
            "sounds-server-joined",
            "sounds-server-left",
            "sounds-peer-server-joined",
            "sounds-peer-server-left",
            "sounds-channel-joined",
            "sounds-channel-switched",
            "sounds-channel-left",
            "sounds-peer-channel-joined",
            "sounds-peer-channel-left",
            "sounds-pokes",
            "sounds-direct",
            "sounds-mentions",
            "sounds-channel-messages",
            "sounds-announcements",
            "sounds-voice_requests",
            "sounds-whispers",
            "sounds-mic-off",
            "sounds-mic-on",
        ] {
            assert!(w.find(switch_id).visible());
        }
        w.click("import-sound-pack", cx);
    });
    assert!(visual.did_prompt_for_paths());
    visual.simulate_path_prompt_response(|opts| {
        assert!(opts.files && !opts.multiple);
        Some(vec![source.clone()])
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        w.render_frame(cx);
        let ws = model.read(cx);
        for sound in [
            Sound::Mention,
            Sound::MicOff,
            Sound::ChannelJoined,
            Sound::PeerChannelJoined,
            Sound::OutputTest,
        ] {
            assert!(ws.sound_pack.in_pack(sound));
            assert!(ws.sound_uses_pack(sound));
            assert!(ws.audio.is_sound_overridden(sound));
            assert!(w.find(("sound-fallback", sound.index())).visible());
        }
        assert!(!ws.sound_pack.in_pack(Sound::Poke));
        assert!(!ws.audio.is_sound_overridden(Sound::Poke));
        assert!(
            w.try_find(("sound-fallback", Sound::Poke.index()))
                .is_none()
        );
        assert!(w.try_find("clear-sound-fallbacks").is_none());

        // Toggle per-sound fallback on Mention and OutputTest without affecting MicOff or PeerChannelJoined.
        w.click(("sound-fallback", Sound::Mention.index()), cx);
        w.click(("sound-fallback", Sound::OutputTest.index()), cx);
        w.render_frame(cx);
        let ws = model.read(cx);
        assert!(ws.sound_pack.in_pack(Sound::Mention));
        assert!(ws.sound_uses_default(Sound::Mention));
        assert!(!ws.sound_uses_pack(Sound::Mention));
        assert!(!ws.audio.is_sound_overridden(Sound::Mention));
        assert!(!ws.audio.is_sound_overridden(Sound::OutputTest));
        assert!(ws.audio.is_sound_overridden(Sound::MicOff));
        assert!(ws.audio.is_sound_overridden(Sound::ChannelJoined));
        assert!(ws.audio.is_sound_overridden(Sound::PeerChannelJoined));
        assert!(w.find("clear-sound-fallbacks").visible());

        // Verify narrow English layout with active fallback switches never overflows horizontally.
        model.update(cx, |this, cx| {
            this.profile.preferences.language = pigeon_client::Language::English;
            crate::i18n::apply(pigeon_client::Language::English);
            cx.notify();
        });
    });
    visual.simulate_resize(size(px(790.), px(1200.)));
    visual.update(|w, cx| {
        w.render_frame(cx);
        assert!(
            w.find(("sound-fallback", Sound::Mention.index()))
                .bounds()
                .right()
                <= w.viewport_size().width
        );
        assert!(w.find("sounds-peer-channel-joined").bounds().right() <= w.viewport_size().width);
        model.update(cx, |this, cx| {
            this.profile.preferences.language = pigeon_client::Language::SimplifiedChinese;
            crate::i18n::apply(pigeon_client::Language::SimplifiedChinese);
            cx.notify();
        });
    });
    visual.simulate_resize(size(px(1100.), px(1200.)));

    // Fallback selection persists to profile.json and survives pack restoration on restart.
    let persisted = ProfileStore::open(temp.path().to_owned())
        .unwrap()
        .profile()
        .unwrap();
    assert!(
        persisted
            .preferences
            .notifications
            .default_sounds
            .contains("mention")
    );
    assert!(
        persisted
            .preferences
            .notifications
            .default_sounds
            .contains("output_test")
    );
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            let path = this.store.sound_pack_path();
            this.sound_pack = crate::settings::packs::PackState::restore(path, w, cx);
            cx.notify();
        });
    });
    visual.run_until_parked();
    visual.update(|w, cx| {
        w.render_frame(cx);
        let ws = model.read(cx);
        assert!(!ws.audio.is_sound_overridden(Sound::Mention));
        assert!(!ws.audio.is_sound_overridden(Sound::OutputTest));
        assert!(ws.audio.is_sound_overridden(Sound::MicOff));
        assert!(ws.audio.is_sound_overridden(Sound::PeerChannelJoined));

        // Clear all fallbacks restores all pack items immediately.
        w.click("clear-sound-fallbacks", cx);
        w.render_frame(cx);
        let ws = model.read(cx);
        assert!(ws.audio.is_sound_overridden(Sound::Mention));
        assert!(ws.audio.is_sound_overridden(Sound::OutputTest));
        assert!(
            ws.profile
                .preferences
                .notifications
                .default_sounds
                .is_empty()
        );

        // Set a fallback again, then import a new pack and verify old fallbacks are cleared.
        w.click(("sound-fallback", Sound::Mention.index()), cx);
        assert!(!model.read(cx).audio.is_sound_overridden(Sound::Mention));
        w.click("import-sound-pack", cx);
    });
    assert!(visual.did_prompt_for_paths());
    visual.simulate_path_prompt_response(|_| Some(vec![second.clone()]));
    visual.run_until_parked();
    visual.update(|w, cx| {
        w.render_frame(cx);
        let ws = model.read(cx);
        assert!(ws.sound_pack.in_pack(Sound::Mention));
        assert!(ws.audio.is_sound_overridden(Sound::Mention));
        assert!(!ws.sound_pack.in_pack(Sound::PeerChannelJoined));
        assert!(
            ws.profile
                .preferences
                .notifications
                .default_sounds
                .is_empty()
        );

        // Reset removes active.pcsound and clears custom overrides.
        let saved = ws.store.sound_pack_path();
        assert!(saved.exists());
        w.click(("sound-fallback", Sound::Mention.index()), cx);
        w.click("reset-sound-pack", cx);
        let ws = model.read(cx);
        assert!(!ws.sound_pack.in_pack(Sound::Mention));
        assert!(!ws.audio.is_sound_overridden(Sound::Mention));
        assert!(
            ws.profile
                .preferences
                .notifications
                .default_sounds
                .is_empty()
        );
        assert!(!saved.exists() && source.exists() && second.exists());
    });
}

#[gpui_kit::test]
fn presence_and_mic_sound_routing_splits_self_and_peer_events(cx: &mut TestAppContext) {
    use crate::workspace::{resolve_presence_sound, resolve_room_transition_sound, sound_enabled};
    use pigeon_audio::Sound;
    use pigeon_client::NotificationPreferences;
    use pigeon_protocol::Presence;

    assert_eq!(resolve_room_transition_sound(None, None), None);
    assert_eq!(resolve_room_transition_sound(Some(1), Some(1)), None);
    assert_eq!(
        resolve_room_transition_sound(None, Some(1)),
        Some(Sound::ChannelJoined)
    );
    assert_eq!(
        resolve_room_transition_sound(Some(1), None),
        Some(Sound::ChannelLeft)
    );
    // Switching directly between voice channels plays a single dedicated cue instead of left + joined.
    assert_eq!(
        resolve_room_transition_sound(Some(1), Some(2)),
        Some(Sound::ChannelSwitched)
    );

    let mut prefs = NotificationPreferences::default();
    assert_eq!(
        resolve_presence_sound(&prefs, Presence::ServerJoined, true, false),
        Sound::ServerJoined
    );
    assert_eq!(
        resolve_presence_sound(&prefs, Presence::ServerLeft, true, false),
        Sound::ServerLeft
    );
    assert_eq!(
        resolve_presence_sound(&prefs, Presence::ChannelJoined, true, false),
        Sound::ChannelJoined
    );
    assert_eq!(
        resolve_presence_sound(&prefs, Presence::ChannelLeft, true, false),
        Sound::ChannelLeft
    );
    assert_eq!(
        resolve_presence_sound(&prefs, Presence::ChannelJoined, false, true),
        Sound::PeerChannelJoined
    );
    assert_eq!(
        resolve_presence_sound(&prefs, Presence::ChannelLeft, false, true),
        Sound::PeerChannelLeft
    );
    // Peer connecting/disconnecting inside current channel falls back to peer channel cue when peer server cue is off.
    assert_eq!(
        resolve_presence_sound(&prefs, Presence::ServerJoined, false, true),
        Sound::PeerChannelJoined
    );
    assert_eq!(
        resolve_presence_sound(&prefs, Presence::ServerLeft, false, true),
        Sound::PeerChannelLeft
    );
    assert_eq!(
        resolve_presence_sound(&prefs, Presence::ServerJoined, false, false),
        Sound::PeerServerJoined
    );
    assert!(!sound_enabled(&prefs, Sound::PeerServerJoined));
    prefs.peer_server_joined = true;
    assert_eq!(
        resolve_presence_sound(&prefs, Presence::ServerJoined, false, true),
        Sound::PeerServerJoined
    );
    assert!(sound_enabled(&prefs, Sound::PeerServerJoined));
    assert!(!sound_enabled(&prefs, Sound::PeerServerLeft));

    // Toggling self vs peer voice channel and mic on/off controls works independently in UI.
    let (model, visual, temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1100.), px(1200.)));
    visual.update(|w, cx| {
        w.render_frame(cx);
        w.click("dock-settings", cx);
        w.click(("settings-page", SettingsPage::Notifications as usize), cx);
        w.click("sounds-channel-switched", cx);
        w.click("sounds-channel-left", cx);
        w.click("sounds-peer-channel-joined", cx);
        w.click("sounds-mic-off", cx);
        let ws = model.read(cx);
        assert!(ws.sound_enabled(Sound::ChannelJoined));
        assert!(!ws.sound_enabled(Sound::ChannelSwitched));
        assert!(!ws.sound_enabled(Sound::ChannelLeft));
        assert!(!ws.sound_enabled(Sound::PeerChannelJoined));
        assert!(ws.sound_enabled(Sound::PeerChannelLeft));
        assert!(!ws.sound_enabled(Sound::MicOff));
        assert!(ws.sound_enabled(Sound::MicOn));
    });
    let saved = ProfileStore::open(temp.path().to_owned())
        .unwrap()
        .profile()
        .unwrap()
        .preferences
        .notifications;
    assert!(saved.channel_joined && !saved.channel_switched && !saved.channel_left);
    assert!(!saved.peer_channel_joined && saved.peer_channel_left);
    assert!(!saved.mic_off && saved.mic_on);
}
