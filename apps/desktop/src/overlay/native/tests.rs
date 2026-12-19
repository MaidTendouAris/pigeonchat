use super::*;
use crate::overlay::{FADE_IN, FADE_OUT, IDLE_HOLD, Session, Speaker};
use std::time::Instant;

#[test]
fn fullscreen_is_client_sized_and_positions_follow_scaled_secondary_monitor() {
    let screen = RECT {
        left: -2560,
        top: -200,
        right: 0,
        bottom: 1240,
    };
    assert!(covers(screen, screen));
    assert!(covers(
        RECT {
            top: -199,
            ..screen
        },
        screen
    ));
    assert!(!covers(
        RECT {
            top: -168,
            ..screen
        },
        screen
    ));
    assert!(!covers(
        RECT {
            bottom: 1200,
            ..screen
        },
        screen
    ));
    let target = Target {
        bounds: screen,
        dpi: 144,
        ..Default::default()
    };
    let size = SIZE {
        cx: target.px(312),
        cy: target.px(62),
    };
    assert_eq!(
        target.position(size, Corner::Voice, OverlayPosition::TopLeft, 177),
        POINT { x: -2533, y: 304 }
    );
    assert_eq!(
        target.position(size, Corner::Messages, OverlayPosition::TopLeft, 177),
        POINT { x: -495, y: 1120 }
    );
    use OverlayPosition::*;
    for (position, x, y) in [
        (TopLeft, -2533, -173),
        (TopRight, -495, -173),
        (BottomLeft, -2533, 1120),
        (BottomRight, -495, 1120),
    ] {
        assert_eq!(
            target.position(size, Corner::Performance, position, 62),
            POINT { x, y }
        );
    }
    let messages = target.position(size, Corner::Messages, BottomRight, 62);
    assert_eq!(messages.y + size.cy + target.px(GAP), 1120);
}

fn pixels(canvas: &Canvas) -> Vec<u8> {
    let mut bytes = vec![
        0;
        (canvas.target.px(MESSAGE_WIDTH)
            * canvas
                .target
                .px((62 + GAP) * crate::overlay::MAX_MESSAGES as i32)
            * 4) as usize
    ];
    let len = bytes.len() as i32;
    unsafe {
        let _ = GdiFlush();
        assert_eq!(
            GetBitmapBits(*canvas.dc.1, len, bytes.as_mut_ptr().cast()),
            len
        );
    }
    bytes
}

#[test]
fn scrolling_moves_only_the_plot_and_frame_loss_keeps_resource_pixels_fixed() -> Result<()> {
    let target = Target {
        dpi: 96,
        ..Default::default()
    };
    let canvas = Canvas::new(target)?;
    let mut panel = Monitor::new(Default::default());
    let mut sample = Sample::example();
    panel.paint(&canvas, &sample, 0)?;
    let original = pixels(&canvas);
    let row = MESSAGE_WIDTH as usize * 4;
    let draws = canvas.draws.get();
    for offset in [36_000, 100_000, 250_000, 4_765_000] {
        let dc = panel.scroll(target, offset, true)?.unwrap();
        unsafe {
            BitBlt(
                canvas.dc.0,
                0,
                0,
                panel.width,
                panel.height,
                Some(dc),
                0,
                0,
                SRCCOPY,
            )?;
        }
        let moved = pixels(&canvas);
        assert_eq!(original[..34 * row], moved[..34 * row]);
        assert_ne!(original[34 * row..70 * row], moved[34 * row..70 * row]);
        assert_eq!(original[70 * row..], moved[70 * row..]);
    }
    assert_eq!(draws, canvas.draws.get());
    for state in [
        Frames::Waiting,
        Frames::Denied,
        Frames::Unavailable,
        Frames::Lost,
        Frames::NoPresents,
    ] {
        sample.frames = state;
        panel.paint(&canvas, &sample, 0)?;
        let waiting = pixels(&canvas);
        assert_eq!(original[98 * row..], waiting[98 * row..]);
        assert!(panel.scroll(target, 0, false)?.is_none());
    }
    sample.chat = None;
    panel.paint(&canvas, &sample, 0)?;
    assert_eq!(
        original[98 * row..144 * row],
        pixels(&canvas)[98 * row..144 * row]
    );
    Ok(())
}

// Optional fixture output uses only our DIB. Never capture the user's desktop.
fn save_sample(session: &Session, name: &str, width: i32, height: i32) -> Result<()> {
    save_bitmap(
        &session.display.as_ref().unwrap().canvas,
        name,
        width,
        height,
    )
}

fn save_bitmap(canvas: &Canvas, name: &str, width: i32, height: i32) -> Result<()> {
    let Some(dir) = std::env::var_os("PIGEONCHAT_OVERLAY_SAMPLES") else {
        return Ok(());
    };
    let target = canvas.target;
    let stride = target.px(MESSAGE_WIDTH) as usize * 4;
    let bytes = pixels(canvas);
    let image =
        image::RgbaImage::from_fn(target.px(width) as u32, target.px(height) as u32, |x, y| {
            let offset = y as usize * stride + x as usize * 4;
            let p = &bytes[offset..offset + 4];
            let a = p[3];
            let unpremultiply = |c: u8| (u16::from(c) * 255 / u16::from(a.max(1))).min(255) as u8;
            image::Rgba([
                unpremultiply(p[2]),
                unpremultiply(p[1]),
                unpremultiply(p[0]),
                a,
            ])
        });
    image.save(std::path::Path::new(&dir).join(name))?;
    Ok(())
}

#[test]
fn scaled_preview_loops_without_repainting_text() -> Result<()> {
    let target = Target {
        dpi: 120,
        ..Default::default()
    };
    let mut canvas = Canvas::new(target)?;
    canvas.opacity = 0.55;
    let mut monitor = Monitor::new(Default::default());
    let mut panel = crate::overlay::performance::Panel::new(
        OverlayPreferences {
            performance: true,
            ..Default::default()
        },
        true,
    );
    let start = Instant::now();
    panel.scroll(start);
    monitor.paint(&canvas, &panel.sample, panel.offset())?;
    panel.dirty = false;
    let initial = pixels(&canvas);
    let draws = canvas.draws.get();
    for i in 0..=144 {
        if i != 0 {
            assert!(panel.scroll(start + std::time::Duration::from_secs_f64(i as f64 / 30.)));
            let dc = monitor.scroll(target, panel.offset(), true)?.unwrap();
            unsafe {
                BitBlt(
                    canvas.dc.0,
                    0,
                    0,
                    target.px(monitor.width),
                    target.px(monitor.height),
                    Some(dc),
                    0,
                    0,
                    SRCCOPY,
                )?;
            }
        }
        if i < 144 {
            save_bitmap(
                &canvas,
                &format!("plot-{i:03}.png"),
                monitor.width,
                monitor.height,
            )?;
        }
    }
    assert_eq!(draws, canvas.draws.get());
    assert_eq!(initial, pixels(&canvas));
    panel.sample.frames = Frames::NoPresents;
    monitor.paint(&canvas, &panel.sample, 0)?;
    save_bitmap(&canvas, "paused.png", monitor.width, monitor.height)?;
    Ok(())
}

#[test]
fn software_surface_preserves_alpha_and_draws_cjk_text() -> Result<()> {
    let canvas = Canvas::new(Target {
        dpi: 144,
        ..Default::default()
    })?;
    canvas.draw(|| {
        canvas.box_at(rect(0., 0., 200., 60.), 10., BG, 0.9);
        canvas.text(
            "小队语音 · Test",
            &canvas.title,
            rect(8., 8., 140., 32.),
            WHITE,
        );
    })?;
    let bytes = pixels(&canvas);
    assert_eq!(bytes[3], 0);
    let pixels = bytes.as_chunks::<4>().0;
    assert!(pixels.iter().any(|p| (227..=232).contains(&p[3])));
    assert!(pixels.iter().filter(|p| p[2] > 180).count() > 30);
    Ok(())
}

#[test]
#[ignore = "briefly shows three click-through layers on an interactive Windows desktop"]
fn live_windows_preserve_focus_and_hit_testing() -> Result<()> {
    unsafe {
        let width = GetSystemMetrics(SM_CXSCREEN);
        let height = GetSystemMetrics(SM_CYSCREEN);
        // Keep the test fixture hidden. Only the HUD windows are shown.
        let fixture = Layer(CreateWindowExW(
            WS_EX_NOACTIVATE,
            w!("STATIC"),
            w!("PigeonChat test"),
            WS_POPUP,
            0,
            0,
            width,
            height,
            None,
            None,
            None,
            None,
        )?);
        let target = Target::inspect(fixture.0, false).expect("monitor-sized borderless window");
        SetWindowPos(
            fixture.0,
            None,
            0,
            0,
            width,
            height - 48,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )?;
        assert!(Target::inspect(fixture.0, false).is_none());
        let foreground = GetForegroundWindow();
        let voice_point = POINT {
            x: target.px(34),
            y: height * 35 / 100 + target.px(18),
        };
        let message_point = POINT {
            x: width - target.px(40),
            y: height - target.px(50),
        };
        let stats_point = POINT {
            x: target.px(40),
            y: target.px(36),
        };
        let hit_test = || [voice_point, message_point, stats_point].map(|p| WindowFromPoint(p));
        let under = hit_test();
        let prefs = OverlayPreferences {
            performance: true,
            ..Default::default()
        };
        let mut session = Session::new(target, prefs, false, Instant::now());
        session.performance.dirty = false;
        let voice = Voice {
            channel: "小队语音".into(),
            status: "正在发言".into(),
            tone: Tone::Live,
            speakers: vec![
                Speaker {
                    name: "云雀".into(),
                    whisper: false,
                },
                Speaker {
                    name: "Pilot".into(),
                    whisper: true,
                },
            ],
            more: 0,
        };
        let started = Instant::now();
        session.present_at(Some(voice), started)?;
        session.present_at(None, started + FADE_IN / 2)?;
        assert!((126..=129).contains(&session.fade.alpha));
        session.present_at(None, started + FADE_IN)?;
        assert_eq!(session.fade.alpha, 255);
        save_sample(&session, "voice.png", VOICE_WIDTH, 90)?;
        let canvas = &session.display.as_ref().unwrap().canvas;
        let background = (target.px(4) * target.px(MESSAGE_WIDTH) + target.px(50)) as usize * 4;
        assert!((139..=141).contains(&pixels(canvas)[background + 3]));
        session.push(Kind::Channel, "云雀", "在大厅集合！", Instant::now());
        session.push(Kind::Channel, "Pilot", "准备好了吗？", Instant::now());
        session.present(None)?;
        save_sample(&session, "messages.png", MESSAGE_WIDTH, 130)?;
        session.performance = crate::overlay::performance::Panel::new(prefs, true);
        session.present(None)?;
        let panel = Monitor::new(prefs.metrics);
        save_sample(&session, "performance.png", panel.width, panel.height)?;
        for _ in 0..10_000 {
            session.present(None)?;
        }
        let display = session.display.as_ref().unwrap();
        assert_eq!(
            display.canvas.draws.get(),
            4,
            "idle updates must not repaint any layer"
        );
        assert!((139..=141).contains(&pixels(&display.canvas)[background + 3]));
        let handles = [
            display.top.as_ref().unwrap().0,
            display.bottom.as_ref().unwrap().0,
            display.stats.as_ref().unwrap().0,
        ];
        for (i, hwnd) in handles.iter().copied().enumerate() {
            let mut bounds = RECT::default();
            GetWindowRect(hwnd, &mut bounds)?;
            let style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            let expected = (WS_EX_LAYERED
                | WS_EX_TOPMOST
                | WS_EX_TRANSPARENT
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE)
                .0;
            assert_eq!(style & expected, expected);
            assert!(IsWindowVisible(hwnd).as_bool());
            if i == 0 {
                assert_eq!(
                    (bounds.left, bounds.top),
                    (target.px(MARGIN), height * 35 / 100)
                );
            } else if i == 1 {
                assert_eq!(
                    (bounds.right, bounds.bottom),
                    (width - target.px(MARGIN), height - target.px(MARGIN))
                );
            } else {
                assert_eq!(
                    (bounds.left, bounds.top),
                    (target.px(MARGIN), target.px(MARGIN))
                );
            }
        }
        assert_eq!(GetForegroundWindow(), foreground);
        assert_eq!(under, hit_test());
        let mut before = RECT::default();
        GetWindowRect(handles[2], &mut before)?;
        session.performance.sample.frames = Frames::NoPresents;
        session.performance.dirty = true;
        session.present(None)?;
        save_sample(
            &session,
            "performance-waiting.png",
            panel.width,
            panel.height,
        )?;
        let mut after = RECT::default();
        GetWindowRect(handles[2], &mut after)?;
        assert_eq!(before, after);
        session.expire(Instant::now() + crate::overlay::MESSAGE_LIFETIME);
        session.present(None)?;
        assert!(!IsWindow(Some(handles[1])).as_bool());
        assert!(IsWindow(Some(handles[0])).as_bool());
        let voice = session.last_voice.take();
        session.prefs.background_transparency = 100;
        session.voice_dirty = true;
        session.present(voice)?;
        let bytes = pixels(&session.display.as_ref().unwrap().canvas);
        assert_eq!(bytes[background + 3], 0);
        assert!(
            bytes
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[3] == 255)
                .count()
                > 40
        );
        save_sample(&session, "voice-transparent.png", VOICE_WIDTH, 90)?;
        session.voice_dirty = true;
        let end = Instant::now();
        session.present_at(None, end)?;
        session.present_at(None, end + IDLE_HOLD + FADE_OUT / 2)?;
        assert!(IsWindowVisible(handles[0]).as_bool());
        assert!((126..=129).contains(&session.fade.alpha));
        session.present_at(None, end + IDLE_HOLD + FADE_OUT)?;
        assert!(!IsWindowVisible(handles[0]).as_bool());
        assert_eq!(session.display.as_ref().unwrap().canvas.draws.get(), 6);
        drop(session);
        assert!(handles.into_iter().all(|h| !IsWindow(Some(h)).as_bool()));
    }
    Ok(())
}
