use super::*;
use crate::{settings::SettingsPage, ui_tests::client};
use gpui_kit::{TestAppContext, px, size, test::TestWindowExt};
use pigeon_client::ProfileStore;
use pigeon_protocol::{DirectMessage, ServerFrame};
use uuid::Uuid;

fn session(now: Instant) -> Session {
    let prefs = OverlayPreferences {
        enabled: true,
        ..Default::default()
    };
    Session::new(Target::default(), prefs, false, now)
}

#[test]
fn short_pauses_and_resumed_speech_do_not_flash_the_voice_panel() {
    let t = Instant::now();
    let mut fade = VoiceFade::default();
    fade.target(true, t, true);
    fade.advance(t + FADE_IN);
    assert_eq!(fade.alpha, 255);
    let idle = t + FADE_IN;
    fade.target(false, idle, true);
    fade.advance(idle + IDLE_HOLD / 2);
    assert_eq!(fade.alpha, 255);
    fade.target(true, idle + IDLE_HOLD / 2, true);
    assert!(fade.transition.is_none());
    let idle = idle + IDLE_HOLD;
    fade.target(false, idle, true);
    let resume = idle + IDLE_HOLD + FADE_OUT / 2;
    fade.advance(resume);
    let mid = fade.alpha;
    assert!((126..=129).contains(&mid));
    fade.target(true, resume, true);
    fade.advance(resume);
    assert_eq!(fade.alpha, mid);
    fade.advance(resume + FADE_IN / 2);
    assert!(fade.alpha > mid);
    fade.advance(resume + FADE_IN);
    assert_eq!(fade.alpha, 255);
}

#[test]
fn notices_are_bounded_private_and_expire_individually() {
    let start = Instant::now();
    let mut s = session(start);
    for i in 0..4 {
        s.push(
            Kind::Channel,
            &i.to_string(),
            "a\nb\u{202e}c",
            start + Duration::from_secs(i),
        );
    }
    assert_eq!(s.messages.len(), 3);
    assert_eq!(s.messages[0].name, "1");
    assert_eq!(s.messages[0].text.as_deref(), Some("a b c"));
    s.expire(start + Duration::from_secs(7));
    assert_eq!(s.messages.len(), 2);
    s.expire(start + Duration::from_secs(9));
    assert!(s.messages.is_empty());
    s.prefs.show_text = false;
    s.push(Kind::Channel, "Alice", "private message", start);
    assert_eq!(s.messages[0].text, None);
    assert_eq!(line(&"测".repeat(400)).chars().count(), 128);
}

#[test]
fn inactive_and_preview_sessions_do_not_queue_real_messages() {
    let mut overlay = Overlay::default();
    overlay.message(Kind::Channel, "Bob", "before");
    assert!(overlay.session.is_none());
    let now = Instant::now();
    overlay.session = Some(Session::new(
        Target::default(),
        Default::default(),
        true,
        now,
    ));
    overlay.message(Kind::Channel, "Bob", "during");
    assert_eq!(overlay.session.as_ref().unwrap().messages.len(), 1);
    overlay.preview_until = Some(now);
    overlay.prepare(Default::default(), false, false);
    assert!(overlay.session.is_none());
    overlay.session = Some(session(now));
    overlay.prepare(Default::default(), true, true);
    assert!(overlay.session.is_none());
}

#[gpui_kit::test]
fn controls_persist_and_fit_narrow_windows(cx: &mut TestAppContext) {
    let (model, visual, temp, _runtime) = client(cx);
    visual.simulate_resize(size(px(1120.), px(2000.)));
    visual.update(|window, cx| {
        window.render_frame(cx);
        window.click("dock-settings", cx);
        window.click(("settings-page", SettingsPage::Overlay as usize), cx);
        assert!(!model.read(cx).profile.preferences.overlay.enabled);
        window.click("overlay-enabled", cx);
        assert!(!model.read(cx).profile.preferences.overlay.performance);
        window.click("overlay-performance", cx);
        assert_eq!(
            model.read(cx).profile.preferences.overlay.position,
            pigeon_client::OverlayPosition::TopLeft
        );
        assert!(model.read(cx).profile.preferences.overlay.auto_hide_voice);
        window.click(("overlay-position", 3usize), cx);
        window.click("overlay-graph", cx);
        window.click("overlay-loss", cx);
        window
            .within("overlay-transparency")
            .click("slider-bar-container", cx);
        window
            .within("overlay-size")
            .click("slider-bar-container", cx);
        window.click(("overlay-detection", 2usize), cx);
        window.click("overlay-game-ram", cx);
        assert!(model.read(cx).overlay.options.extra.game_ram);
        assert_eq!(
            model.read(cx).overlay.options.detection,
            options::Detection::Registered
        );
        window.click("overlay-hide-idle", cx);
        window.click("overlay-text", cx);
        window.click("overlay-voice", cx);
        assert!(window.find("overlay-preview").visible());
        if !permissions::elevated() {
            use gpui_kit::component::WindowExt as _;
            window.click("overlay-elevate", cx);
            window.render_frame(cx);
            assert!(window.has_active_dialog(cx));
            window.press("escape", cx);
            window.render_frame(cx);
            assert!(!window.has_active_dialog(cx));
        }
    });
    visual.run_until_parked();
    let prefs = ProfileStore::open(temp.path().into())
        .unwrap()
        .profile()
        .unwrap()
        .preferences
        .overlay;
    assert!(prefs.enabled && prefs.messages && !prefs.show_text && !prefs.voice);
    assert!(!prefs.auto_hide_voice);
    assert_eq!(prefs.position, pigeon_client::OverlayPosition::BottomRight);
    assert!(!prefs.metrics.graph && !prefs.metrics.loss && prefs.metrics.latency);
    assert!(prefs.performance);
    assert_eq!(prefs.background_transparency, 50);
    let restored = Overlay::load(&ProfileStore::open(temp.path().into()).unwrap(), prefs);
    assert_eq!(restored.options.scale, 130);
    assert!(restored.options.extra.game_ram);
    assert_eq!(restored.options.detection, options::Detection::Registered);
    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|window, cx| {
        window.render_frame(cx);
        for id in [
            "overlay-enabled",
            "overlay-performance",
            "overlay-graph",
            "overlay-low01",
            "overlay-loss",
            "overlay-voice",
            "overlay-hide-idle",
            "overlay-messages",
            "overlay-text",
            "overlay-preview",
            "overlay-add-game",
            "overlay-game-vram",
            "overlay-cpu-temp",
            "overlay-check",
        ] {
            assert!(window.find(id).bounds().right() <= window.viewport_size().width);
        }
    });
}

#[gpui_kit::test]
fn voice_uses_call_not_selection_and_honors_mute_and_whispers(cx: &mut TestAppContext) {
    let (model, visual, _temp, _runtime) = client(cx);
    visual.update(|_, cx| {
        model.update(cx, |w, _| {
            w.selected = Some(2);
            w.profile.preferences.overlay.auto_hide_voice = true;
            assert!(w.overlay_voice().is_none());
            w.status.speakers.insert(2);
            assert!(w.overlay_voice().is_none(), "quiet continuous packets");
            w.status.transmitting = true;
            assert!(w.overlay_voice().is_none());
            w.status.microphone_active = true;
            assert_eq!(w.overlay_voice().unwrap().tone, Tone::Live);
            w.status.microphone_active = false;
            w.status.audible_speakers.insert(2);
            assert!(w.overlay_voice().is_some());
            w.profile.preferences.overlay.auto_hide_voice = false;
            w.status.speakers.extend([1, 2, 99]);
            w.status.transmitting = true;
            let voice = w.overlay_voice().unwrap();
            assert_eq!(voice.channel, "Lobby");
            assert_eq!(voice.tone, Tone::Live);
            assert_eq!(voice.speakers.len(), 1);
            assert_eq!(voice.speakers[0].name, "Remote");
            w.snapshot.as_mut().unwrap().members[1].room = Some(2);
            assert!(w.overlay_voice().unwrap().speakers.is_empty());
            w.status.incoming_whispers.insert(2);
            w.status.whispering = true;
            let voice = w.overlay_voice().unwrap();
            assert_eq!(voice.tone, Tone::Whisper);
            assert!(voice.speakers[0].whisper);
            w.toggle_member_mute("remote");
            assert!(w.overlay_voice().unwrap().speakers.is_empty());
            w.toggle_member_mute("remote");
            w.mic_muted = true;
            assert_eq!(w.overlay_voice().unwrap().tone, Tone::Muted);
            w.deafened = true;
            assert!(w.overlay_voice().unwrap().speakers.is_empty());
        })
    });
}

#[gpui_kit::test]
fn only_live_incoming_frames_reach_the_overlay(cx: &mut TestAppContext) {
    let (model, visual, _temp, _runtime) = client(cx);
    visual.update(|_, cx| {
        model.update(cx, |w, _| {
            w.overlay.session = Some(session(Instant::now()));
            let message = |id, channel, sender: &str| pigeon_protocol::Message {
                id,
                channel,
                sender: sender.into(),
                name: sender.into(),
                client_id: Uuid::new_v4(),
                text: "集合".into(),
                sent_at: 0,
                recalled: false,
                recalled_by_admin: false,
                state: Default::default(),
                reply: None,
            };
            w.control(ServerFrame::History {
                channel: 1,
                before: None,
                messages: vec![message(1, 1, "remote")],
                more: false,
            });
            for msg in [message(2, 1, "local"), message(3, 2, "remote")] {
                w.control(ServerFrame::Message { message: msg });
            }
            let mut direct = DirectMessage {
                id: Uuid::new_v4(),
                sender: "local".into(),
                recipient: "remote".into(),
                sender_name: "Local".into(),
                recipient_name: "Remote".into(),
                text: "私聊".into(),
                sent_at: 1,
            };
            w.control(ServerFrame::Direct {
                message: direct.clone(),
            });
            assert!(w.overlay.session.as_ref().unwrap().messages.is_empty());
            std::mem::swap(&mut direct.sender, &mut direct.recipient);
            direct.id = Uuid::new_v4();
            w.private_active = Some("remote".into());
            for _ in 0..2 {
                w.control(ServerFrame::Message {
                    message: message(4, 1, "remote"),
                });
                w.control(ServerFrame::Direct {
                    message: direct.clone(),
                });
            }
            let session = w.overlay.session.as_ref().unwrap();
            assert_eq!(session.messages.len(), 1);
            assert_eq!(session.messages[0].kind, Kind::Channel);
            w.control(ServerFrame::Poked {
                name: "Remote".into(),
                text: String::new(),
            });
            assert_eq!(w.overlay.session.as_ref().unwrap().messages.len(), 1);
            let mut state = w.snapshot.clone().unwrap();
            state.room = Some(2);
            w.control(ServerFrame::Snapshot { state });
            assert!(w.overlay.session.as_ref().unwrap().messages.is_empty());

            // Voice channel enter/leave notices reach the overlay while in a voice channel;
            // server-only join/leave events outside the current voice channel do not.
            w.control(ServerFrame::Presence {
                event: pigeon_protocol::Presence::ServerJoined,
                in_channel: false,
                member: Some("Outsider".into()),
            });
            w.control(ServerFrame::Presence {
                event: pigeon_protocol::Presence::ServerLeft,
                in_channel: false,
                member: Some("Outsider".into()),
            });
            assert!(w.overlay.session.as_ref().unwrap().messages.is_empty());

            w.control(ServerFrame::Presence {
                event: pigeon_protocol::Presence::ChannelJoined,
                in_channel: true,
                member: Some("Alice".into()),
            });
            w.control(ServerFrame::Message {
                message: message(5, 2, "remote"),
            });
            let msgs = &w.overlay.session.as_ref().unwrap().messages;
            assert_eq!(msgs.len(), 2);
            assert_eq!(msgs[0].kind, Kind::Notice);
            assert_eq!(msgs[0].name, "Alice");
            assert_eq!(msgs[1].kind, Kind::Channel);
            w.overlay.clear_channel_messages();
            let msgs = &w.overlay.session.as_ref().unwrap().messages;
            assert_eq!(msgs.len(), 1);
            assert_eq!(msgs[0].kind, Kind::Notice);

            let mut left = w.snapshot.clone().unwrap();
            left.room = None;
            w.control(ServerFrame::Snapshot { state: left });
            assert!(w.overlay.session.as_ref().unwrap().messages.is_empty());
            w.control(ServerFrame::Presence {
                event: pigeon_protocol::Presence::ChannelLeft,
                in_channel: true,
                member: Some("Alice".into()),
            });
            assert!(w.overlay.session.as_ref().unwrap().messages.is_empty());
        })
    });
}
