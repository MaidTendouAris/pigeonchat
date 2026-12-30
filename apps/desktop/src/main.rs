#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[macro_use]
mod i18n;
mod appearance;
mod avatars;
mod bot;
mod cache;
mod chat_text;
mod community;
mod details;
mod files;
mod join;
mod mentions;
mod menus;
mod messaging;
mod motion;
#[cfg(windows)]
mod overlay;
mod scrolling;
mod settings;
mod subwindows;
mod tray;
#[cfg(test)]
mod ui_tests;
mod updates;
mod view;
mod workspace;

use anyhow::Result;
use gpui_kit::*;
use pigeon_audio::Audio;
use pigeon_client::ProfileStore;
use workspace::Workspace;

fn main() -> Result<()> {
    if std::env::args_os().skip(1).any(|a| {
        matches!(
            a.to_str(),
            Some(
                "-nogui"
                    | "--nogui"
                    | "--pair"
                    | "--setup"
                    | "--status"
                    | "--logs"
                    | "--mcp-config"
            )
        )
    }) {
        return pigeon_bot::cli::run();
    }
    anyhow::ensure!(
        env!("CARGO_PKG_VERSION") == pigeon_protocol::APP_VERSION,
        "Desktop and protocol builds differ"
    );
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--version")) {
        println!(
            "PigeonChat {} (protocol {})",
            env!("CARGO_PKG_VERSION"),
            pigeon_protocol::VERSION
        );
        return Ok(());
    }
    #[cfg(windows)]
    updates::wait_for_parent();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let store = ProfileStore::desktop()?;
    let profile = store.profile()?;
    let identity = store.identity()?;
    let audio = Audio::start(
        profile.input_device.clone(),
        profile.output_device.clone(),
        profile.ptt_key.unwrap_or(workspace::DEFAULT_PTT),
        settings::voice_options(&profile.preferences),
    )?;
    let handle = runtime.handle().clone();

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            i18n::apply(profile.preferences.language);
            crate::appearance::apply(&profile.preferences, cx);
            let silent = cfg!(windows)
                && profile.preferences.startup
                && profile.preferences.start_hidden
                && std::env::args_os().nth(1).is_some_and(|s| s == "--tray");
            let min_size = workspace::main_min_size();
            let options = WindowOptions {
                window_bounds: Some(workspace::restore_window_bounds(
                    profile.preferences.window,
                    min_size,
                    cx,
                )),
                window_min_size: Some(min_size),
                focus: !silent,
                show: !silent,
                app_id: Some("PigeonChat".into()),
                ..Default::default()
            };
            let opening = gpui_kit::open_window(options, cx, move |window, cx| {
                window.set_window_title("PigeonChat");
                cx.new(|cx| {
                    Workspace::start_update_checks(cx);
                    let workspace =
                        Workspace::new(window, cx, handle, store, profile, identity, audio);
                    #[cfg(windows)]
                    let workspace = {
                        let mut ws = workspace;
                        if silent && !ws.hide_to_tray(window, cx) {
                            crate::tray::show_window(window);
                            window.activate_window();
                        }
                        if std::env::args_os()
                            .nth(3)
                            .is_some_and(|arg| arg == "--overlay-settings")
                        {
                            ws.open_settings(settings::SettingsPage::Overlay);
                        }
                        ws
                    };
                    workspace
                })
            });
            cx.spawn(async move |cx| match opening.await {
                Ok(_) if silent => {}
                Ok(_) => cx.update(|cx| cx.activate(true)),
                Err(error) => {
                    eprintln!(
                        "{}",
                        localized!(
                            "无法打开 PigeonChat：{error}",
                            "Cannot open PigeonChat · {error}"
                        )
                    );
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    // GPUI defers DestroyWindow. Disconnect pending UI Automation
                    // queries before AccessKit can be asked for bounds on a dead
                    // HWND. Only do this on final exit, never on hide-to-tray.
                    #[cfg(windows)]
                    cx.foreground_executor()
                        .spawn(async {
                            // SAFETY: called on the UI thread, outside WM_CLOSE,
                            // with no remaining application windows or arguments.
                            let _ = unsafe {
                                windows::Win32::UI::Accessibility::UiaDisconnectAllProviders()
                            };
                        })
                        .detach();
                    cx.quit();
                }
            })
            .detach();
        });
    Ok(())
}
