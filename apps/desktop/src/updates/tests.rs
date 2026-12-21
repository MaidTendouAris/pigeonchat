use super::*;
use gpui_kit::{TestAppContext, px, size, test::TestWindowExt};

fn release(tag: &str) -> Release {
    Release {
        tag: tag.into(),
        package: Some(Package {
            size: 1000,
            sha256: [7; 32],
        }),
    }
}

#[test]
fn persists_schedule_snooze_and_failures_across_restarts() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("check.json");
    let mut state = Updates::new(path.clone());
    let start = now();
    assert!(state.history.due(start));
    let newer = release("v999.1.0");
    state.history.record(Ok(newer.clone()), false, start);
    assert!(state.history.banner(start).is_some());
    state.history.dismissed = Some(start + 10);
    state.save();
    assert!(!state.save_failed);
    let mut state = Updates::new(path.clone());
    let h = &mut state.history;
    assert!(!h.due(start + DAY - 1));
    assert!(h.due(start + DAY));
    assert!(h.due(start - 1));
    assert!(h.banner(start + DAY).is_none());
    assert!(h.banner(start + DAY + 10).is_some());
    h.record(Err(Problem::Network), false, start + DAY);
    assert_eq!(h.available(), Some(&newer));
    assert_eq!(h.checked, Some(start));
    assert!(!h.due(start + DAY + RETRY - 1));
    assert!(h.due(start + DAY + RETRY));
    h.record(Ok(newer), true, start + DAY + 1);
    assert!(h.banner(start + DAY + 1).is_some());
    h.dismissed = Some(start + DAY + 1);
    h.record(Ok(release("v999.2.0")), false, start + DAY + 2);
    assert!(h.banner(start + DAY + 2).is_some());
    h.disabled = true;
    assert!(!h.due(start + 4 * DAY));
    state.save();
    assert!(Updates::new(path.clone()).history.disabled);
    std::fs::write(&path, b"{").unwrap();
    assert!(Updates::new(path).history.due(start));
}

#[test]
fn skips_downgrades_and_invalidates_replaced_downloads() {
    for tag in ["v0.0.0", VERSION, &format!("{VERSION}+build"), "not-a-tag"] {
        assert!(!release(tag).is_newer());
    }
    let temp = tempfile::tempdir().unwrap();
    let mut updates = Updates::new(temp.path().join("check.json"));
    let mut r = release("v999.1.0");
    updates.checked(Ok(r.clone()), true);
    let staged = NamedTempFile::new_in(&temp).unwrap().into_temp_path();
    let target = staged.to_path_buf();
    updates.ready = Some(staged);
    updates.checked(Ok(r.clone()), false);
    assert!(target.exists());
    r.package.as_mut().unwrap().sha256[0] += 1;
    updates.checked(Ok(r), false);
    assert!(!target.exists());
    assert!(updates.ready.is_none());
}

#[gpui_kit::test]
fn banner_settings_and_opt_out_preserve_session(cx: &mut TestAppContext) {
    let (model, visual, _temp, _runtime) = crate::ui_tests::client(cx);
    visual.simulate_resize(size(px(790.), px(510.)));
    visual.update(|window, cx| {
        model.update(cx, |ws, cx| {
            ws.profile.preferences.page_animations = false;
            ws.updates.checked(Ok(release("v999.0.0")), false);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("update-show").visible());
        window.click("update-later", cx);
        assert!(model.read(cx).updates.history.banner(now()).is_none());
        model.update(cx, |ws, cx| {
            ws.updates.checked(Ok(release("v999.1.0")), false);
            cx.notify();
        });
        window.render_frame(cx);
        window.click("update-show", cx);
        assert!(model.read(cx).settings_page == SettingsPage::Updates);
        assert!(window.find("update-check").visible());
        assert!(window.find("update-release").visible());
        if install::SUPPORTED {
            assert!(window.find("update-download").visible());
        }
        assert!(model.read(cx).snapshot.is_some());
    });
    visual.simulate_resize(size(px(1200.), px(860.)));
    visual.update(|window, cx| {
        window.render_frame(cx);
        window.click("update-auto", cx);
        assert!(
            Updates::new(model.read(cx).updates.path.clone())
                .history
                .disabled
        );
        window.click("settings-back", cx);
        assert!(model.read(cx).snapshot.is_some());
        assert!(model.read(cx).panel == Panel::Chat);
    });
}

#[cfg(all(windows, target_arch = "x86_64"))]
#[gpui_kit::test]
fn restart_respects_transfers_and_discard_removes_staged_file(cx: &mut TestAppContext) {
    let (model, visual, temp, _runtime) = crate::ui_tests::client(cx);
    let staged = NamedTempFile::new_in(&temp).unwrap().into_temp_path();
    let path = staged.to_path_buf();
    visual.simulate_resize(size(px(1040.), px(780.)));
    visual.update(|window, cx| {
        model.update(cx, |ws, cx| {
            ws.profile.preferences.page_animations = false;
            ws.open_settings(SettingsPage::Updates);
            ws.updates.checked(Ok(release("v999.0.0")), false);
            ws.updates.ready = Some(staged);
            ws.files
                .tickets
                .insert(uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.find("update-restart").visible());
        assert!(model.read(cx).restart_blocked());
        model.update(cx, |ws, cx| {
            ws.install_update(window, cx);
            assert!(ws.updates.idle() && ws.updates.ready.is_some());
            ws.files.tickets.clear();
            ws.backup_busy = true;
            assert!(ws.restart_blocked());
            ws.backup_busy = false;
            assert!(!ws.restart_blocked());
            cx.notify();
        });
        window.render_frame(cx);
        window.click("update-discard", cx);
        assert!(!path.exists());
        assert!(model.read(cx).updates.ready.is_none());
        assert!(model.read(cx).snapshot.is_some());
    });
}
