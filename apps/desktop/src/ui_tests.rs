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

fn with_subwindow<R>(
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
                address: "127.0.0.1:49000".into(),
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
        assert_eq!(model.read(cx).profile.address, "127.0.0.1:49000");
        assert_eq!(
            model.read(cx).fields.address.read(cx).value().as_str(),
            "127.0.0.1:49000"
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
        window.click("sounds-peer-server", cx);
        assert!(model.read(cx).profile.preferences.notifications.peer_server);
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
    assert!(saved.preferences.notifications.peer_server);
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
        w.click(("channel-kind", 0usize), cx);
        assert!(!model.read(cx).channel_form.category);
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

fn snapshot() -> Snapshot {
    Snapshot {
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
fn inbox_and_composer_are_separate_from_live_chat(cx: &mut TestAppContext) {
    let (model, visual, _temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            let state = this.snapshot.as_mut().unwrap();
            state.tools.as_mut().unwrap().mail_days = 7;
            state.members[0].role = Role::Member;
            this.letters.push(pigeon_protocol::Letter {
                id: 9,
                sender: "remote".into(),
                name: "Remote".into(),
                text: "你好".into(),
                read: false,
                sent_at: 1,
            });
            this.open_direct("remote".into(), window, cx);
            this.set_compose("online only", window, cx);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("leave-mail", cx);
    });
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::ComposeMail("remote".into()),
        |w, cx| {
            w.click("send-mail", cx);
            assert!(model.read(cx).notice.as_ref().unwrap().contains("2000"));
            w.press("escape", cx);
        },
    );
    visual.run_until_parked();
    visual.update(|window, cx| {
        window.click("mail-button", cx);
    });
    with_subwindow(visual, &model, &SubWindowKey::Inbox, |w, cx| {
        w.click(("mail-delete", 9usize), cx);
        assert_eq!(model.read(cx).letters.len(), 1);
        w.click(("mail-cancel", 9usize), cx);
        w.click(("mail-reply", 9usize), cx);
    });
    with_subwindow(
        visual,
        &model,
        &SubWindowKey::ComposeMail("remote".into()),
        |w, _| {
            assert!(w.find("send-mail").visible());
        },
    );
    visual.update(|_, cx| {
        assert_eq!(
            model.read(cx).fields.compose.read(cx).value().as_str(),
            "online only"
        );
    });
}

#[gpui_kit::test]
fn local_contacts_follow_the_server_certificate_and_survive_reload(cx: &mut TestAppContext) {
    let (model, visual, temp, _runtime) = client(cx);
    visual.update(|window, cx| {
        window.render_frame(cx);
        window.click("member-remote", cx);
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
    use gpui_kit::WindowVisibility;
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
            this.request(
                Command::SaveChannel {
                    channel: None,
                    password: None,
                    parent: None,
                    name: "Text".into(),
                    topic: String::new(),
                    capacity: 0,
                    access: Default::default(),
                    lifetime: None,
                    description: None,
                    category: None,
                    text_only: Some(true),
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
    wait(visual, &|w| w.channel(3).is_some());
    visual.update(|w, cx| {
        model.update(cx, |this, cx| {
            this.select_channel(3, w, cx);
            cx.notify();
        })
    });
    wait(visual, &|w| w.file_block().is_none());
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
        let height = w.find(("expand-image", 0usize)).bounds().size.height;
        w.click(("expand-image", 0usize), cx);
        w.render_frame(cx);
        assert!(w.find(("expand-image", 0usize)).bounds().size.height > height);
        w.click(("expand-image", 0usize), cx);
        w.click(("save-file", 0usize), cx);
    });
    assert!(visual.did_prompt_for_new_path());
    visual.simulate_new_path_selection(|_| Some(dest.clone()));
    visual.run_until_parked();
    visual.simulate_visibility_change(WindowVisibility::Hidden);
    wait(visual, &|_| dest.exists());
    visual.simulate_visibility_change(WindowVisibility::Visible);
    assert_eq!(std::fs::read(&dest).unwrap(), std::fs::read(&src).unwrap());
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
    wait(visual, &|w| w.panel == Panel::Chat);
    visual.update(|w, cx| {
        w.press("escape", cx);
        let mut png = std::io::Cursor::new(vec![]);
        image::RgbaImage::new(3, 3)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let screenshot = gpui_kit::Image::from_bytes(gpui_kit::ImageFormat::Png, png.into_inner());
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_image(&screenshot));
        w.press("ctrl-v", cx);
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
        assert!(start.elapsed() < Duration::from_secs(4));
        std::thread::sleep(Duration::from_millis(15));
    }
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
fn settings_notifications_stack_vertically_and_identity_tabs_switch(cx: &mut TestAppContext) {
    let (model, visual, _temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(790.), px(900.)));
    visual.update(|window, cx| {
        model.update(cx, |this, cx| {
            this.open_settings(SettingsPage::Notifications);
            cx.notify();
        });
        window.render_frame(cx);
        let pokes = window.find("sounds-pokes").bounds();
        let direct = window.find("sounds-direct").bounds();
        let mentions = window.find("sounds-mentions").bounds();
        let mic = window.find("sounds-mic").bounds();
        assert!(direct.top() >= pokes.bottom());
        assert!(mentions.top() >= direct.bottom());
        assert!(mic.top() >= mentions.bottom());
        assert!(direct.right() <= window.viewport_size().width);
        assert!(mic.right() <= window.viewport_size().width);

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
                this.inform(format!("Notice {i}"));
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
                activity: Some(Box::default()),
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

    // Exercise the redesigned Current Server Settings sub-window (3 sections + 5 File Transfer tabs).
    with_subwindow(visual, &model, &SubWindowKey::ServerSettings, |w, cx| {
        // Section 0: Overview & Access.
        assert!(w.find("save-server-password").visible());

        // Section 1: Messaging & Channels.
        w.click(("srv-nav", 1usize), cx);
        w.render_frame(cx);
        assert!(w.find(("chat-toggle", 0usize)).visible());
        assert!(w.find(("chat-step", 0usize)).visible());

        // Section 2: File Transfer (5 segmented tabs).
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

        w.click(("file-tab", 2usize), cx);
        w.render_frame(cx);
        assert!(w.find("lim-val-small_mib").visible());
        w.click("lim-val-small_mib", cx);
        w.render_frame(cx);
        assert!(w.find("change-limit").visible());
        w.click("cancel-limit", cx);
        w.render_frame(cx);
        assert!(w.try_find("file-sw-auto-clean").is_some());

        w.click(("file-tab", 3usize), cx);
        w.render_frame(cx);
        assert!(w.find(("file-role-opt", 0usize)).visible());

        w.click(("file-tab", 4usize), cx);
        w.render_frame(cx);
        assert!(w.find("inspect-files").visible());
        assert!(w.try_find("preview-clean").is_some());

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
