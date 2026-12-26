//! Only inspect the foreground window and its image name. Never enumerate
//! running processes, inspect their modules, or rely on localized titles.
use super::*;
use crate::overlay::options::{Detection, Options};
use std::{
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use windows::{Win32::System::Threading::*, core::PWSTR};

#[derive(Default)]
pub(in crate::overlay) struct Probe {
    last: Option<(HWND, u32, Instant, Option<PathBuf>)>,
    automatic: bool,
    layout: Option<(pigeon_client::OverlayMetrics, Extra, (i32, i32))>,
}

impl Probe {
    pub(super) fn dimensions(
        &mut self,
        prefs: OverlayPreferences,
        extra: Extra,
    ) -> Option<(i32, i32)> {
        if !extra.enabled(prefs) {
            return None;
        }
        if let Some((m, e, size)) = self.layout
            && m == prefs.metrics
            && e == extra
        {
            return Some(size);
        }
        let size = Monitor::layout(prefs.metrics, extra);
        self.layout = Some((prefs.metrics, extra, size));
        Some(size)
    }
    pub(super) fn accepts(
        &mut self,
        window: HWND,
        pid: u32,
        class: &[u16],
        full: bool,
        options: &Options,
    ) -> bool {
        if options.detection == Detection::Fullscreen
            || (full && options.detection == Detection::Automatic)
        {
            return full;
        }
        if options.detection == Detection::Registered && options.games.is_empty() {
            return false;
        }
        let now = Instant::now();
        if self.last.as_ref().is_none_or(|(prev, id, time, _)| {
            (*prev, *id) != (window, pid) || now.duration_since(*time) > Duration::from_secs(5)
        }) {
            let path = image_path(pid);
            self.automatic = recognizable(&String::from_utf16_lossy(class), path.as_deref());
            self.last = Some((window, pid, now, path));
        }
        let path = self.last.as_ref().and_then(|x| x.3.as_deref());
        path.is_some_and(|p| options.registered(p))
            || (options.detection == Detection::Automatic && self.automatic)
    }
}

fn image_path(pid: u32) -> Option<PathBuf> {
    // SAFETY: query-only access, bounded UTF-16 output and an owned handle.
    unsafe {
        let process = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        QueryFullProcessImageNameW(
            *process,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
        Some(OsString::from_wide(&buf[..len as usize]).into())
    }
}

fn recognizable(class: &str, path: Option<&Path>) -> bool {
    let class = class.to_ascii_lowercase();
    if class.starts_with("chrome_widgetwin")
        || matches!(
            class.as_str(),
            "#32770" | "mozillawindowclass" | "cabinetwclass" | "consolewindowclass"
        )
    {
        return false;
    }
    let exe = path
        .and_then(Path::file_name)
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if [
        "launcher",
        "crashreport",
        "crashpad",
        "unins",
        "updater",
        "unitycrash",
        "anticheat",
        "redist",
        "bootstrap",
        "setup.exe",
    ]
    .iter()
    .any(|s| exe.contains(s))
        || matches!(
            exe.as_str(),
            "unity.exe"
                | "unrealeditor.exe"
                | "ue4editor.exe"
                | "wallpaper32.exe"
                | "wallpaper64.exe"
        )
    {
        return false;
    }
    if matches!(
        class.as_str(),
        "unitywndclass"
            | "unrealwindow"
            | "valve001"
            | "dota2"
            | "cryengine"
            | "grcwindow"
            | "iw5"
            | "lwjgl"
    ) {
        return true;
    }
    let path = path
        .map(|p| p.to_string_lossy().to_ascii_lowercase().replace('/', "\\"))
        .unwrap_or_default();
    let library = [
        r"\steamapps\common\",
        r"\epic games\",
        r"\gog games\",
        r"\xboxgames\",
        r"\riot games\",
    ]
    .iter()
    .any(|root| path.contains(root));
    exe.ends_with("-win64-shipping.exe")
        || exe.ends_with("-win32-shipping.exe")
        || (library
            && (matches!(
                class.as_str(),
                "sdl_app"
                    | "sdl3_app"
                    | "glfw30"
                    | "engine"
                    | "godot"
                    | "godot_engine"
                    | "gamemakerstudio"
                    | "applicationframewindow"
            ) || path.contains(r"\binaries\win64\")
                || path.contains(r"\game\bin\win64\")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn avoid_treating_browsers_launchers_and_random_sdl_apps_as_games() {
        let check = |class, exe: &str| recognizable(class, Some(Path::new(exe)));
        assert!(check("UnityWndClass", r"D:\games\example.exe"));
        assert!(check("UnrealWindow", r"E:\demo.exe"));
        assert!(check(
            "SDL_app",
            r"D:\SteamApps\common\Game\game\bin\win64\game.exe"
        ));
        assert!(!check("UnityWndClass", r"E:\Unity.exe"));
        assert!(!check("UnrealWindow", r"E:\Games\launcher.exe"));
        assert!(!check("SDL_app", r"D:\Tools\ffplay.exe"));
        assert!(!check(
            "Chrome_WidgetWin_1",
            r"D:\steamapps\common\demo\Binaries\Win64\browser.exe"
        ));
        let mut probe = Probe::default();
        let mut opts = Options {
            detection: Detection::Registered,
            ..Default::default()
        };
        let pid = std::process::id();
        assert!(!probe.accepts(HWND::default(), pid, &[], true, &opts));
        opts.games.push(image_path(pid).unwrap());
        assert!(probe.accepts(HWND::default(), pid, &[], false, &opts));
        opts.detection = Detection::Fullscreen;
        assert!(!probe.accepts(HWND::default(), pid, &[], false, &opts));
    }
}
